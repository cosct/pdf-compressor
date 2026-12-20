use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use minisign_verify::{PublicKey, Signature};
use tempfile::TempDir;

use crate::config::Context;
use crate::fsutil::{regular, Storage};
use crate::{tools, Result};

pub fn public_key(configured: &str) -> Result<PublicKey> {
    let configured = configured.trim();
    if configured.starts_with("untrusted comment: ") {
        return Ok(PublicKey::decode(configured)?);
    }
    if let Ok(key) = PublicKey::from_base64(configured) {
        return Ok(key);
    }
    let text = String::from_utf8(STANDARD.decode(configured)?)?;
    Ok(PublicKey::decode(text.trim())?)
}

pub fn signature(encoded: &str) -> Result<Signature> {
    if encoded.len() > 16 * 1024 {
        return Err("signature is oversized".into());
    }
    let text = String::from_utf8(STANDARD.decode(encoded.trim())?)?;
    let lines: Vec<_> = text.lines().collect();
    if lines.len() != 4
        || !lines[0].starts_with("untrusted comment: ")
        || lines[1].is_empty()
        || !lines[2].starts_with("trusted comment: ")
        || lines[3].is_empty()
    {
        return Err(
            "signature must outer-base64 encode the complete four-line minisign text".into(),
        );
    }
    Ok(Signature::decode(&text)?)
}

pub fn encode_signature(text: &str) -> Result<String> {
    let encoded = STANDARD.encode(text.as_bytes());
    signature(&encoded)?;
    Ok(encoded)
}

pub fn verify_file(key: &PublicKey, path: &Path, encoded: &str) -> Result<()> {
    regular(path)?;
    let signature = signature(encoded)?;
    let mut verifier = key.verify_stream(&signature).map_err(|error| {
        format!(
            "minisign verification setup failed for {}: {error}",
            path.display()
        )
    })?;
    let mut file = File::open(path)?;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        verifier.update(&buffer[..count]);
    }
    verifier.finalize().map_err(|error| {
        format!(
            "minisign signature verification failed for {}: {error}",
            path.display()
        )
    })?;
    Ok(())
}

pub fn existing_signature(key: &PublicKey, path: &Path) -> Result<String> {
    let detached = detached_path(path);
    let metadata = regular(&detached).map_err(|error| format!("missing release signature {}: {error}; set the signing secret or supply a verified .sig", detached.display()))?;
    if metadata.len() > 16 * 1024 {
        return Err("detached signature is oversized".into());
    }
    let encoded = std::fs::read_to_string(detached)?.trim().to_owned();
    verify_file(key, path, &encoded)?;
    Ok(encoded)
}

pub fn detached_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".sig");
    PathBuf::from(name)
}

// No private key value can be formatted by a Debug implementation, included in
// an argv, or written outside a target-local owner-only temporary directory.
pub struct Signer {
    _directory: TempDir,
    key_path: PathBuf,
    password: String,
    comment: String,
}

impl Signer {
    pub fn from_environment(context: &Context) -> Result<Option<Self>> {
        let secret = match std::env::var("TAURI_SIGNING_PRIVATE_KEY") {
            Ok(secret) if !secret.trim().is_empty() => secret,
            Ok(_) | Err(std::env::VarError::NotPresent) => return Ok(None),
            Err(_) => return Err("TAURI_SIGNING_PRIVATE_KEY is not UTF-8".into()),
        };
        let password = match std::env::var("TAURI_SIGNING_PRIVATE_KEY_PASSWORD") {
            Ok(password) => password,
            Err(std::env::VarError::NotPresent) => String::new(),
            Err(_) => return Err("TAURI_SIGNING_PRIVATE_KEY_PASSWORD is not UTF-8".into()),
        };
        Ok(Some(Self::new(
            &context.storage,
            &secret,
            password,
            format!(
                "{} v{} release",
                context.release.product_name, context.version
            ),
        )?))
    }

    fn new(storage: &Storage, secret: &str, password: String, comment: String) -> Result<Self> {
        if password.contains(['\n', '\r', '\0']) || password.len() > 1023 {
            return Err("minisign password must be a single line of at most 1023 bytes".into());
        }
        let text = secret_text(secret)?;
        let directory = storage.temp("signing-key-")?;
        let key_path = directory.path().join("release.key");
        storage.write_new(&key_path, text.as_bytes(), 0o600)?;
        Ok(Self {
            _directory: directory,
            key_path,
            password,
            comment,
        })
    }

    pub fn sign(&self, path: &Path) -> Result<String> {
        self.sign_many(&[path.to_path_buf()])?
            .pop()
            .ok_or_else(|| "minisign returned no signature".into())
    }

    pub fn sign_many(&self, paths: &[PathBuf]) -> Result<Vec<String>> {
        let first = paths.first().ok_or("no files to sign")?;
        for path in paths {
            regular(path)?;
        }
        let directory = first.parent().ok_or("signing input has no parent")?;
        let signature_path = native_signature_path(first);
        if signature_path.exists() {
            return Err("native signature output already exists".into());
        }
        for path in paths.iter().skip(1) {
            if native_signature_path(path).exists() {
                return Err("native signature output already exists".into());
            }
        }
        let mut command = tools::command("minisign", directory);
        command
            .arg("-S")
            .arg("-s")
            .arg(&self.key_path)
            .arg("-m")
            .arg(first)
            .arg("-x")
            .arg(&signature_path)
            .arg("-t")
            .arg(&self.comment)
            .arg("-q")
            .args(paths.iter().skip(1))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        detach_controlling_terminal(&mut command);
        let mut child = command.spawn().map_err(|error| {
            format!("cannot run official minisign: {error}; install minisign or set MINISIGN")
        })?;
        let input = (|| -> std::io::Result<()> {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| std::io::Error::other("minisign has no private stdin pipe"))?;
            stdin.write_all(self.password.as_bytes())?;
            stdin.write_all(b"\n")?;
            // Dropping stdin closes the pipe: an unexpected second prompt gets
            // EOF rather than inheriting a terminal or hanging for user input.
            Ok(())
        })();
        let output = child.wait_with_output()?;
        // Do not forward minisign stdout/stderr: secret/key/password diagnostics
        // are never allowed to enter a CI log. The independently verified result
        // below supplies non-sensitive failure information.
        if !output.status.success() {
            return Err(format!(
                "official minisign failed ({}); check the signing key/password and tool version",
                output.status
            )
            .into());
        }
        if let Err(error) = input {
            if error.kind() != std::io::ErrorKind::BrokenPipe {
                return Err(error.into());
            }
        }
        paths
            .iter()
            .map(|path| {
                let file = native_signature_path(path);
                regular(&file)?;
                let text = std::fs::read_to_string(&file)?;
                let encoded = encode_signature(&text)?;
                std::fs::remove_file(file)?;
                Ok(encoded)
            })
            .collect()
    }
}

#[cfg(unix)]
fn detach_controlling_terminal(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    extern "C" {
        fn setsid() -> std::ffi::c_int;
    }
    // Detach from any controlling terminal so minisign cannot open /dev/tty
    // and hang waiting for an interactive passphrase; it reads only from our
    // private stdin pipe.
    // SAFETY: setsid() is POSIX async-signal-safe and runs between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn native_signature_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".minisig");
    PathBuf::from(name)
}

fn secret_text(secret: &str) -> Result<String> {
    let secret = secret.trim();
    let text = if secret.starts_with("untrusted comment: ") {
        secret.to_owned()
    } else {
        String::from_utf8(STANDARD.decode(secret).map_err(|_| {
            "signing secret must be minisign text or its outer base64, never a key filename"
        })?)?
    };
    let lines: Vec<_> = text.lines().collect();
    if lines.len() != 2 || !lines[0].starts_with("untrusted comment: ") || lines[1].is_empty() {
        return Err("signing secret is not a complete two-line minisign key".into());
    }
    STANDARD
        .decode(lines[1])
        .map_err(|_| "signing secret has an invalid minisign key body")?;
    Ok(format!("{}\n{}\n", lines[0], lines[1]))
}

#[cfg(test)]
pub mod fixtures {
    // Published prehashed fixture from minisign-verify 0.2.5's upstream tests.
    // It signs the exact bytes b"test"; no fixture private key is needed.
    pub const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    pub const TEXT: &str = "untrusted comment: signature from minisign secret key\nRUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\ntrusted comment: timestamp:1556193335\tfile:test\ny/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==\n";
}

#[cfg(test)]
mod tests {
    use super::*;
    use fixtures::{KEY, TEXT};

    #[test]
    fn complete_minisign_outer_base64_round_trip_verifies_final_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("asset");
        std::fs::write(&path, b"test").unwrap();
        let encoded = encode_signature(TEXT).unwrap();
        assert_eq!(
            String::from_utf8(STANDARD.decode(&encoded).unwrap()).unwrap(),
            TEXT
        );
        verify_file(&public_key(KEY).unwrap(), &path, &encoded).unwrap();
        std::fs::write(&path, b"Test").unwrap();
        assert!(verify_file(&public_key(KEY).unwrap(), &path, &encoded).is_err());
    }

    #[test]
    fn wrong_public_key_and_incomplete_or_tampered_signature_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("asset");
        std::fs::write(&path, b"test").unwrap();
        let release: crate::config::ReleaseConfig =
            serde_json::from_str(include_str!("../../packaging/release.json")).unwrap();
        assert!(verify_file(
            &public_key(&release.updater_public_key).unwrap(),
            &path,
            &encode_signature(TEXT).unwrap()
        )
        .is_err());
        assert!(signature(TEXT.lines().nth(1).unwrap()).is_err());
        let tampered = TEXT.replace("file:test", "file:other");
        assert!(verify_file(
            &public_key(KEY).unwrap(),
            &path,
            &encode_signature(&tampered).unwrap()
        )
        .is_err());
        let lines: Vec<_> = TEXT.lines().collect();
        assert!(signature(&STANDARD.encode(lines[..3].join("\n"))).is_err());
    }

    #[test]
    fn absent_detached_signature_fails_and_valid_one_is_not_resigned() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("asset");
        std::fs::write(&path, b"test").unwrap();
        let key = public_key(KEY).unwrap();
        assert!(existing_signature(&key, &path).is_err());
        let encoded = encode_signature(TEXT).unwrap();
        std::fs::write(detached_path(&path), format!("{encoded}\n")).unwrap();
        assert_eq!(existing_signature(&key, &path).unwrap(), encoded);
    }

    #[test]
    #[ignore = "requires MINISIGN pointing to the official 0.12 SDK; uses only a freshly generated temporary test key"]
    fn official_minisign_signs_test_bytes_and_independent_verifier_rejects_tampering() {
        assert!(
            std::env::var_os("MINISIGN").is_some(),
            "set MINISIGN to the official SDK path"
        );
        let target = tempfile::tempdir().unwrap();
        let storage = Storage::new(target.path()).unwrap();
        let temporary = storage.temp("native-signing-test-").unwrap();
        let generated_key = temporary.path().join("ephemeral-test.key");
        let generated_public = temporary.path().join("ephemeral-test.pub");
        // This is not a production secret or release asset. Generate an
        // unencrypted disposable key solely to exercise the official tool ABI.
        let generated = tools::command("minisign", temporary.path())
            .args(["-G", "-W", "-q"])
            .arg("-s")
            .arg(&generated_key)
            .arg("-p")
            .arg(&generated_public)
            .output()
            .unwrap();
        assert!(
            generated.status.success(),
            "ephemeral minisign key generation failed"
        );
        let signer = Signer::new(
            &storage,
            &std::fs::read_to_string(&generated_key).unwrap(),
            String::new(),
            "xtask disposable test".into(),
        )
        .unwrap();
        let key = public_key(&std::fs::read_to_string(&generated_public).unwrap()).unwrap();
        let paths = [
            temporary.path().join("test first.bin"),
            temporary.path().join("test second.bin"),
        ];
        for path in &paths {
            storage
                .write_new(path, b"minisign test bytes", 0o600)
                .unwrap();
        }
        let signatures = signer.sign_many(&paths).unwrap();
        assert_eq!(signatures.len(), 2);
        for (path, encoded) in paths.iter().zip(&signatures) {
            verify_file(&key, path, encoded).unwrap();
            assert_eq!(
                String::from_utf8(STANDARD.decode(encoded).unwrap())
                    .unwrap()
                    .lines()
                    .count(),
                4
            );
        }
        std::fs::write(&paths[1], b"tampered bytes").unwrap();
        assert!(verify_file(&key, &paths[1], &signatures[1]).is_err());
        assert!(verify_file(&public_key(KEY).unwrap(), &paths[0], &signatures[0]).is_err());
    }

    #[test]
    fn compatibility_secret_is_text_not_a_filename_and_temp_key_is_private() {
        let text = "untrusted comment: unit test only\ndGVzdA==\n";
        assert_eq!(secret_text(&STANDARD.encode(text)).unwrap(), text);
        assert!(secret_text("/home/user/.minisign/minisign.key").is_err());
        let target = tempfile::tempdir().unwrap();
        let storage = Storage::new(target.path()).unwrap();
        assert!(Signer::new(&storage, text, "first\nsecond".into(), "test".into()).is_err());
        let signer = Signer::new(&storage, text, String::new(), "test".into()).unwrap();
        let key = signer.key_path.clone();
        assert!(key.starts_with(storage.root.join("tmp")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(signer);
        assert!(!key.exists());
    }

    #[cfg(unix)]
    #[test]
    fn detached_child_has_no_controlling_terminal_and_reads_stdin_pipe() {
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", "if (: </dev/tty) 2>/dev/null; then exit 2; fi; cat"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        detach_controlling_terminal(&mut command);
        let mut child = command.spawn().unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(b"pipe-ok\n").unwrap();
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "status: {}", output.status);
        assert_eq!(output.stdout, b"pipe-ok\n");
    }
}
