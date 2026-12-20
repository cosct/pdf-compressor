mod archive;
mod build;
mod bundle;
mod cli;
mod config;
mod finalize;
mod fsutil;
mod signing;
mod stage;
mod target;
mod tools;
mod verify;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn main() {
    if let Err(error) = run() {
        eprintln!("xtask: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    use cli::{Action, BuildPackage};
    let args = cli::Args::parse(std::env::args_os().skip(1))?;
    if args.action == Action::Help {
        print!("{}", cli::HELP);
        return Ok(());
    }
    let context = config::Context::load()?;
    if args.action == Action::Paths {
        println!(
            "{}",
            serde_json::to_string_pretty(&context.paths(args.target)?)?
        );
        return Ok(());
    }
    let _lock = context.storage.lock()?;
    match args.action {
        Action::Build => build::build(&context, args.target, args.package),
        Action::Stage => stage::stage(&context, args.target, args.force),
        Action::Bundle => bundle::bundle(&context, args.target, args.format, args.force),
        Action::Package => {
            if context.stage_dir(args.target).exists() && !args.force {
                return Err(
                    "stage already exists; package needs --force or a fresh Cargo target directory"
                        .into(),
                );
            }
            build::build(&context, args.target, BuildPackage::All)?;
            stage::stage(&context, args.target, args.force)?;
            bundle::bundle(&context, args.target, args.format, args.force)
        }
        Action::Verify => verify::verify(
            &context,
            args.target,
            args.format,
            args.assets_dir.as_deref(),
        ),
        Action::Finalize => finalize::finalize(
            &context,
            args.assets_dir.as_deref(),
            args.tag.as_deref().ok_or("missing release tag")?,
            args.notes_file.as_deref(),
            args.pub_date.as_deref(),
            args.force,
        ),
        Action::Help | Action::Paths => unreachable!("handled above"),
    }
}

#[cfg(test)]
pub(crate) fn test_context(target_directory: &std::path::Path) -> config::Context {
    config::Context {
        workspace: fsutil::canonical_path(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap(),
        )
        .unwrap(),
        storage: fsutil::Storage::new(target_directory).unwrap(),
        release: serde_json::from_str(include_str!("../../packaging/release.json")).unwrap(),
        version: semver::Version::parse("1.0.0").unwrap(),
    }
}
