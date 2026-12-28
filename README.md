# kdzextractor-rs

[![CI](https://github.com/v0x3lsy/Kdzextractor/actions/workflows/ci.yml/badge.svg)](https://github.com/v0x3lsy/Kdzextractor/actions/workflows/ci.yml)

Standalone, dependency-free Rust rewrite of the LG KDZ/DZ firmware utilities.
This repository is a fork of [ganixdev/Kdzextractor](https://github.com/ganixdev/Kdzextractor);
the Rust implementation lives on the default `rust` branch.

The original tools are the Python
[Kdzextractor](https://github.com/ganixdev/Kdzextractor) scripts by IOMonster /
Elliott Mitchell / Cybojenix, based on the format work in
[ehem/kdztools](https://github.com/ehem/kdztools).

One small native binary with no runtime dependencies: zlib compression, MD5,
CRC32, GPT parsing and ext4 bitmap scanning are all implemented in Rust.

## Features

- `unkdz` / `mkkdz` - list, extract and rebuild LG KDZ archives (formats v0, v1, v2)
- `undz` / `mkdz` - list, extract and rebuild LG DZ archives (chunks, slices, full image)
- `image2chunks` - split raw partition images into DZ `.chunk` files
  (`--ext4`, `--sparse`, `--probe`)
- `merge` - merge numbered pieces (`system_901120.bin`, ...) into one image
- `gpt` - inspect GPT images and list partitions

## Building

Requires Rust 1.74 or newer. No C compiler or external libraries are needed.

```sh
cargo build --release
```

The binary is written to `target/release/kdzextractor` (`kdzextractor.exe` on
Windows). To install it into Cargo's bin directory:

```sh
cargo install --path .
```

The binary also works when copied or symlinked under a subcommand name
(`unkdz`, `mkkdz`, `undz`, `mkdz`, `image2chunks`, `merge`, `mergerboot`,
`mergersystem`, `gpt`), matching the original multi-script layout.

## Usage

```text
kdzextractor <command> [options]
```

Run `kdzextractor <command> --help` for the full option list.

### KDZ archives

```sh
# List embedded files
kdzextractor unkdz -f firmware.kdz -l

# Extract all embedded files (default directory: kdzextracted)
kdzextractor unkdz -f firmware.kdz -x

# Extract one file by index, into a custom directory
kdzextractor unkdz -f firmware.kdz -s 0 -d out

# Rebuild a KDZ from an extracted directory
kdzextractor mkkdz -f rebuild.kdz -m -d kdzextracted
```

Extraction also writes `.kdz.params` and, when present, `kdz_extras.bin`.

### DZ archives

```sh
# List slices and chunks
kdzextractor undz -f firmware.dz -l

# Extract raw .chunk files (default directory: dzextracted)
kdzextractor undz -f firmware.dz -x

# Extract and decompress specific chunks (by ID), or all chunks
kdzextractor undz -f firmware.dz -c 0 5

# Extract whole slices as .image files with .image.params sidecars
kdzextractor undz -f firmware.dz -s

# Extract the complete archive as image.img
kdzextractor undz -f firmware.dz -i

# Rebuild a DZ archive from chunk files and .dz.params
kdzextractor mkdz -f rebuild.dz -m -d dzextracted
```

### Modifying and rebuilding images

```sh
# Extract a slice
kdzextractor undz -f firmware.dz -s 51 -d dzextracted

# Edit dzextracted/system.image, then split it back into chunks
kdzextractor image2chunks --ext4 dzextracted/system.image

# Merge chunks into a plain image
kdzextractor merge -f system.img -p system -d dzextracted

# Inspect the GPT of an image
kdzextractor gpt -f system.img
```

`image2chunks` reads a `<image>.params` sidecar produced by `undz -s` and
offers three strategies:

- `--ext4` - parse the ext4 superblock, group descriptors and block bitmaps
  directly in Rust (recommended for ext4 images, works on every platform)
- `--sparse` - use `SEEK_DATA`/`SEEK_HOLE` (Unix only)
- `--probe` - treat all-zero blocks as empty (portable)

## Notes

- As with the original tools, rebuilt KDZ archives may be rejected by LG's
  official flashing tools because of undocumented verification fields in the
  DZ header. Extraction and round-tripping are byte-identical for archives
  produced by these tools.
- `image2chunks --ext4` avoids external `ext2simg` entirely.

## Credits

This is a clean Rust rewrite of the original Python tools:

- Original `unkdz` / `undz` / `merge` tools: Copyright 2013 "IOMonster"
  (thecubed on XDA and GitHub)
- `undz` / `mkdz` / `image2chunks` and DZ format work: Copyright 2016
  Elliott Mitchell, with reference to [ehem/kdztools](https://github.com/ehem/kdztools)
- `mergersystem.py` / `mergerboot.py` idea: Cybojenix

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
