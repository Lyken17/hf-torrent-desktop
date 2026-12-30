// Optional real-Hub test. The CLI initiates both TCP connections on loopback.
import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { promisify } from 'node:util'
import WebTorrent from '../target/hf-cli-interop/node_modules/webtorrent/index.js'

const cli = 'target/release/hf-torrent'
const folder = await mkdtemp(join(tmpdir(), 'hf-torrent-'))
const torrentFile = join(folder, 'tiny.torrent')
const sender = join(folder, 'sender')
const client = new WebTorrent({
  tracker: false, dht: false, lsd: false, utp: false, webSeeds: false,
  natUpnp: false, natPmp: false
})

async function download (...args) {
  const { stdout } = await promisify(execFile)(
    cli, ['download', '--no-discovery', '--json', ...args], { timeout: 60000 }
  )
  return JSON.parse(stdout)
}

async function verify (dir, files) {
  for (const file of files) {
    const data = await readFile(join(dir, file.path))
    assert.equal(createHash('sha256').update(data).digest('hex'), file.sha256)
  }
}

let seed
try {
  const source = await download(
    'hf-internal-testing/tiny-random-bert', 'onnx/model.onnx', 'pytorch_model.bin',
    '--revision', 'f171d7baecaf37b5da5a3616d8833b9969753535', '--mode', 'https',
    '--export', torrentFile, '-o', sender
  )
  const total = source.files.reduce((sum, file) => sum + file.size, 0)
  assert.equal(source.http_bytes, total)
  const store = join(folder, 'webtorrent')
  const torrent = client.add(await readFile(torrentFile), { path: store })
  await once(torrent, 'ready', { signal: AbortSignal.timeout(10000) })
  assert.equal(torrent.infoHash, source.info_hash)
  const peer = '127.0.0.1:' + client.address().port
  seed = spawn(cli, [
    'seed', torrentFile, '-o', sender, '--no-discovery', '--peer', peer,
    '--seed-seconds', '45'
  ], { stdio: 'inherit' })
  const stopped = once(seed, 'exit')
  await once(torrent, 'done', { signal: AbortSignal.timeout(30000) })
  await verify(join(store, source.commit), source.files)
  seed.kill('SIGINT')
  assert.equal((await stopped)[0], 130)

  const copy = await download(
    torrentFile, '--mode', 'peers', '--peer', peer, '-o', join(folder, 'receiver')
  )
  assert.equal(copy.http_bytes, 0)
  assert.equal(copy.bt_bytes, total)
  assert.equal(copy.info_hash, source.info_hash)
  await verify(copy.weights_dir, source.files)
  console.log(`PASS CLI ↔ WebTorrent ${WebTorrent.VERSION}, ${total} bytes each way`)
} finally {
  seed?.kill('SIGTERM')
  await promisify(client.destroy.bind(client))()
  await rm(folder, { recursive: true, force: true })
}
