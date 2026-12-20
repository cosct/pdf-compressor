/**
 * package.json is the only manually edited application version.
 * Sync native workspace members and Android, or check without writing.
 * Usage: node scripts/sync-version.mjs [--check] [--tag v1.0.0]
 */
import { readFileSync, writeFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

export const repositoryRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const members = [
  ['pdf-core', 'crates/pdf-core/Cargo.toml'],
  ['pdf-core-ffi', 'crates/pdf-core-ffi/Cargo.toml'],
  ['pdf-compressor-gui', 'crates/pdf-compressor-gui/Cargo.toml'],
  ['xtask', 'xtask/Cargo.toml'],
]

export function validVersion(version) {
  if (typeof version !== 'string') return false
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+([0-9A-Za-z.-]+))?$/.exec(version)
  if (!match || !match.slice(1, 4).every((part) => /^(0|[1-9]\d*)$/.test(part))) return false
  const prerelease = match[4]?.split('.') ?? []
  const build = match[5]?.split('.') ?? []
  return prerelease.every((part) => part && (!/^\d+$/.test(part) || /^(0|[1-9]\d*)$/.test(part)))
    && build.every((part) => part)
}

function packageVersion(text, version, file) {
  const section = /^\[package\][^\n]*\n[\s\S]*?(?=^\[|$(?![\s\S]))/m.exec(text)
  if (!section || !/^version[ \t]*=[ \t]*"[^"]+"/m.test(section[0])) {
    throw new Error(`No explicit [package] version in ${file}`)
  }
  const updated = section[0].replace(
    /^(version[ \t]*=[ \t]*")[^"]+("[^\r\n]*)/m,
    (_, prefix, suffix) => `${prefix}${version}${suffix}`,
  )
  return text.slice(0, section.index) + updated + text.slice(section.index + section[0].length)
}

function lockedVersions(text, version, names = members.map(([name]) => name)) {
  const found = new Set()
  const updated = text.replace(/\[\[package\]\][\s\S]*?(?=\n\[\[package\]\]|$(?![\s\S]))/gm, (block) => {
    if (/^source[ \t]*=/m.test(block)) return block
    const name = /^name[ \t]*=[ \t]*"([^"]+)"/m.exec(block)?.[1]
    if (!names.includes(name)) return block
    if (found.has(name) || !/^version[ \t]*=[ \t]*"[^"]+"/m.test(block)) {
      throw new Error(`Invalid workspace package block for ${name} in Cargo.lock`)
    }
    found.add(name)
    return block.replace(
      /^(version[ \t]*=[ \t]*")[^"]+("[^\r\n]*)/m,
      (_, prefix, suffix) => `${prefix}${version}${suffix}`,
    )
  })
  for (const name of names) {
    if (!found.has(name)) throw new Error(`No workspace package block for ${name} in Cargo.lock`)
  }
  return updated
}

export function versionUpdates(root, tag) {
  const read = (file) => readFileSync(resolve(root, file), 'utf8')
  const version = JSON.parse(read('package.json')).version
  if (!validVersion(version)) throw new Error(`Invalid version in package.json: ${version}`)
  if (tag !== undefined && tag !== `v${version}`) {
    throw new Error(`Tag ${tag} does not match package.json version ${version}`)
  }

  // Preflight every target before any write, including the lock and Android.
  const updates = members.map(([, file]) => {
    const original = read(file)
    return { file, original, updated: packageVersion(original, version, file) }
  })
  const lock = read('Cargo.lock')
  updates.push({ file: 'Cargo.lock', original: lock, updated: lockedVersions(lock, version) })
  const fuzzFile = 'crates/pdf-core/fuzz/Cargo.lock'
  const fuzzLock = read(fuzzFile)
  updates.push({ file: fuzzFile, original: fuzzLock, updated: lockedVersions(fuzzLock, version, ['pdf-core']) })
  const gradleFile = 'android/app/build.gradle.kts'
  const gradle = read(gradleFile)
  if (!/^\s*versionName[ \t]*=[ \t]*"[^"]+"/m.test(gradle)) {
    throw new Error(`No versionName in ${gradleFile}`)
  }
  const updatedGradle = gradle.replace(
    /^(\s*versionName[ \t]*=[ \t]*")[^"]+("[^\r\n]*)/m,
    (_, prefix, suffix) => `${prefix}${version}${suffix}`,
  )
  updates.push({ file: gradleFile, original: gradle, updated: updatedGradle })
  return { version, updates }
}

export function run(args = process.argv.slice(2)) {
  let root = repositoryRoot
  let check = false
  let tag
  for (let index = 0; index < args.length; index += 1) {
    const argument = args[index]
    if (argument === '--check') check = true
    else if (argument === '--root' || argument === '--tag') {
      const value = args[++index]
      if (!value || value.startsWith('--')) throw new Error(`Missing value for ${argument}`)
      if (argument === '--root') root = resolve(value)
      else tag = value
    } else throw new Error(`Unknown argument: ${argument}`)
  }

  const { version, updates } = versionUpdates(root, tag)
  const changed = updates.filter(({ original, updated }) => original !== updated)
  if (check) {
    if (changed.length) {
      for (const { file } of changed) console.error(`Version drift: ${file} (expected ${version})`)
      return 1
    }
    console.log(`All native and Android versions agree on ${version}.`)
    return 0
  }
  for (const { file, updated } of changed) {
    writeFileSync(resolve(root, file), updated)
    console.log(`${file}: version -> ${version}`)
  }
  if (!changed.length) console.log(`All native and Android versions already agree on ${version}.`)
  return 0
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    process.exitCode = run()
  } catch (error) {
    console.error(error.message)
    process.exitCode = 1
  }
}
