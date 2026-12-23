import { expect, test } from "bun:test"
import { zstdCompressSync, zstdDecompressSync } from "node:zlib"
import { Zstd } from "#zstd"

test("saved state is readable across the legacy Bun, Node and active snapshot codecs", async () => {
  const storage = Buffer.alloc(32780)
  for (let index = 0; index < storage.length; index++) storage[index] = (index * 73) ^ (index >> 3)
  for (const bytes of [storage.subarray(5, 5), storage.subarray(5, 32773)]) {
    const frame = await Zstd.compress(bytes, 1)
    expect(Buffer.from(await Bun.zstdDecompress(frame))).toEqual(bytes)
    expect(zstdDecompressSync(frame)).toEqual(bytes)
    expect(Buffer.from(await Zstd.decompress(zstdCompressSync(bytes)))).toEqual(bytes)
    expect(Buffer.from(await Zstd.decompress(await Bun.zstdCompress(bytes, { level: 1 })))).toEqual(bytes)
  }
})

test("corrupt snapshots reject instead of replacing session state", async () => {
  await expect(Zstd.decompress(Buffer.from("invalid frame"))).rejects.toThrow()
})
