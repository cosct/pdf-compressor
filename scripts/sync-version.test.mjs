import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { validVersion, versionUpdates } from './sync-version.mjs'

const script = fileURLToPath(new URL('./sync-version.mjs', import.meta.url))
const members = [
  ['pdf-core', 'crates/pdf-core/Cargo.toml'],
  ['pdf-core-ffi', 'crates/pdf-core-ffi/Cargo.toml'],
  ['pdf-compressor-gui', 'crates/pdf-compressor-gui/Cargo.toml'],
  ['xtask', 'xtask/Cargo.toml'],
]

function fixture(t, version = '1.0.0') {
  const root = mkdtempSync(join(tmpdir(), 'pdf-native-version-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const write = (file, text) => {
    mkdirSync(dirname(join(root, file)), { recursive: true })
    writeFileSync(join(root, file), text)
  }
  write('package.json', JSON.stringify({ version }))
  for (const [name, file] of members) {
    write(file, `[package]\nname = "${name}"\nversion = "1.0.0"\n\n[dependencies]\nexample = { version = "9.8.7" }\n`)
  }
  write('Cargo.lock', '# generated fixture\nversion = 4\n\n' + members.map(([name]) => (
    `[[package]]\nname = "${name}"\nversion = "1.0.0"\n`
  )).join('\n') + '\n[[package]]\nname = "pdf-core"\nversion = "0.1.0"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\nchecksum = "unchanged"\n')
  write('crates/pdf-core/fuzz/Cargo.lock', 'version = 4\n\n[[package]]\nname = "pdf-core"\nversion = "1.0.0"\n\n[[package]]\nname = "pdf-core-fuzz"\nversion = "0.0.0"\n')
  write('android/app/build.gradle.kts', 'android {\n    defaultConfig {\n        versionCode = 2\n        versionName = "1.0.0"\n    }\n}\n')
  return { root, write }
}

function snapshot(root) {
  return Object.fromEntries(['package.json', 'Cargo.lock', 'crates/pdf-core/fuzz/Cargo.lock', 'android/app/build.gradle.kts', ...members.map(([, file]) => file)]
    .map((file) => [file, readFileSync(join(root, file), 'utf8')]))
}

function invoke(root, ...args) {
  return spawnSync(process.execPath, [script, '--root', root, ...args], {
    cwd: tmpdir(), encoding: 'utf8', timeout: 10000,
  })
}

test('native version check succeeds without changing any file', (t) => {
  const { root } = fixture(t)
  const before = snapshot(root)
  const result = invoke(root, '--check', '--tag', 'v1.0.0')
  assert.equal(result.status, 0, result.stderr)
  assert.deepEqual(snapshot(root), before)
})

test('drift check covers GUI, xtask, lock and Android without writing', (t) => {
  const { root } = fixture(t, '1.1.0')
  const before = snapshot(root)
  const result = invoke(root, '--check')
  assert.equal(result.status, 1)
  assert.match(result.stderr, /pdf-compressor-gui\/Cargo.toml/)
  assert.match(result.stderr, /xtask\/Cargo.toml/)
  assert.match(result.stderr, /Cargo.lock/)
  assert.match(result.stderr, /version drift|Version drift/)
  assert.deepEqual(snapshot(root), before)
})

test('sync updates only owned package versions and Android versionName', (t) => {
  const { root } = fixture(t, '1.1.0-rc.1+build.2')
  const result = invoke(root)
  assert.equal(result.status, 0, result.stderr)
  for (const [, file] of members) {
    const text = readFileSync(join(root, file), 'utf8')
    assert.match(text, /version = "1.1.0-rc.1\+build.2"/)
    assert.match(text, /example = \{ version = "9.8.7" \}/)
  }
  const lock = readFileSync(join(root, 'Cargo.lock'), 'utf8')
  assert.match(lock, /name = "pdf-core"\nversion = "0.1.0"\nsource/)
  assert.match(lock, /checksum = "unchanged"/)
  const gradle = readFileSync(join(root, 'android/app/build.gradle.kts'), 'utf8')
  assert.match(gradle, /versionCode = 2/)
  assert.match(gradle, /versionName = "1.1.0-rc.1\+build.2"/)
  assert.equal(invoke(root, '--check').status, 0)
})

test('a tag mismatch cannot synchronize the workspace', (t) => {
  const { root } = fixture(t, '1.1.0')
  const before = snapshot(root)
  const result = invoke(root, '--tag', 'v1.0.0')
  assert.equal(result.status, 1)
  assert.match(result.stderr, /does not match/)
  assert.deepEqual(snapshot(root), before)
})

test('missing lock member fails preflight before any writes', (t) => {
  const { root, write } = fixture(t, '1.1.0')
  write('Cargo.lock', 'version = 4\n\n[[package]]\nname = "pdf-core"\nversion = "1.0.0"\n')
  const before = snapshot(root)
  const result = invoke(root)
  assert.equal(result.status, 1)
  assert.match(result.stderr, /workspace package block/)
  assert.deepEqual(snapshot(root), before)
})

test('missing Android target fails before updating crate versions', (t) => {
  const { root } = fixture(t, '1.1.0')
  rmSync(join(root, 'android/app/build.gradle.kts'))
  const before = members.map(([, file]) => readFileSync(join(root, file), 'utf8'))
  const result = invoke(root)
  assert.equal(result.status, 1)
  assert.deepEqual(members.map(([, file]) => readFileSync(join(root, file), 'utf8')), before)
})

test('invalid versions fail before any writes', (t) => {
  const { root } = fixture(t, '01.0.0')
  const before = snapshot(root)
  const result = invoke(root)
  assert.equal(result.status, 1)
  assert.match(result.stderr, /Invalid version/)
  assert.deepEqual(snapshot(root), before)
})

test('semver accepts valid prerelease/build identifiers and rejects malformed input', () => {
  for (const version of ['0.0.0', '1.0.0', '1.0.0-rc.1', '1.0.0-0', '1.0.0+001', '1.0.0-a-b.c+build.2']) {
    assert.ok(validVersion(version), version)
  }
  for (const version of ['v1.0.0', '01.0.0', '1.01.0', '1.0', '1.0.0-01', '1.0.0-', '1.0.0-a..b', '1.0.0+']) {
    assert.ok(!validVersion(version), version)
  }
})

test('independent fuzz lock is checked and synchronized without changing its crate version', (t) => {
  const { root, write } = fixture(t)
  write('crates/pdf-core/fuzz/Cargo.lock', 'version = 4\n\n[[package]]\nname = "pdf-core"\nversion = "0.10.0"\n\n[[package]]\nname = "pdf-core-fuzz"\nversion = "0.0.0"\n')
  const before = snapshot(root)
  assert.equal(invoke(root, '--check').status, 1)
  assert.deepEqual(snapshot(root), before)
  assert.equal(invoke(root).status, 0)
  const lock = readFileSync(join(root, 'crates/pdf-core/fuzz/Cargo.lock'), 'utf8')
  assert.match(lock, /name = "pdf-core"\nversion = "1.0.0"/)
  assert.match(lock, /name = "pdf-core-fuzz"\nversion = "0.0.0"/)
})

test('release checks require the canonical v-prefixed tag', (t) => {
  const { root } = fixture(t)
  assert.equal(invoke(root, '--check', '--tag', '1.0.0').status, 1)
  assert.equal(invoke(root, '--check', '--tag', 'v1.0.0').status, 0)
})

test('preflight exposes all seven synchronized targets', (t) => {
  const { root } = fixture(t)
  assert.equal(versionUpdates(root).updates.length, 7)
})
