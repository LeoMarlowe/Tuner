# Tuner

Pure-Rust, low-RAM, native Windows spatial audio engine, per-device equalizer, and local Dolby Atmos Studio.

## Features

- **Native Windows COM APO (`tuner_apo.dll`)** — Runs directly inside `audiodg.exe` with zero real-time heap allocations, zero virtual-driver hop, and automatic one-click attachment across connected & paired speakers and headphones.
- **Studio-Precision 64-bit DSP (`tuner-core`)**
  - Full `f64` biquad filter pipeline (10-band Graphic EQ, Dolby Access-style Intelligent EQ `Balanced`/`Warm`/`Detailed`, Game `Performance mode`, Bass Boost, Clarity harmonic exciter, adaptive Dialogue Enhancer).
  - 4× oversampled intersample true-peak look-ahead mastering limiter (`-1.0 dBTP` Bluetooth AAC/SBC/LDAC-safe ceiling).
  - Real binaural HRTF & 14-channel HeSuVi Dolby Atmos HRIR partitioned FFT convolution with a 120 Hz bass-preserved crossover.
  - **Small Speaker Boost** — Psychoacoustic virtual bass ("missing fundamental" harmonic synthesizer), 24 dB/oct 85 Hz sub-sonic cone protection, plastic-box de-mud & missing-tweeter sparkle recovery, and bass-safe desktop stereo widening for budget PC speakers.
- **Per-Device Persistence & Instant Output Switching** — Every audio output keeps its own independent profiles and 16-band Parametric EQ calibration (with built-in measured AutoEQ targets including Soundcore Space Q45, plus `.txt` import/export). Switch live Windows playback outputs directly inside Tuner.
- **Local Dolby Atmos Studio** — Native decoding of unencrypted Dolby TrueHD Atmos & E-AC-3 JOC Atmos (`.mkv`, `.mp4`, `.m4a`, `.thd`, `.ec3`, `.wav`), real studio-measured **Neumann KU100 (`SADIE II D1`)** & custom `.sofa` full-sphere 3D HRTF rendering, interactive 3D object visualizer, and offline 24-bit TPDF-dithered WAV / FLAC / remuxed MKV export.
- **Modern Native Desktop UI (`tuner.exe`)** — Frameless dark Obsidian / Nyx UI synced to native display refresh rate (180 Hz+), system tray with active/bypassed icon and global shortcuts (`Ctrl+Alt+T`, `Ctrl+Alt+P`), Windows startup support, and built-in GitHub Releases self-updater.

## Building from Source

```powershell
cargo build --workspace --release
cargo test --workspace --release
```

Outputs:
- `target\release\tuner.exe`
- `target\release\tuner_apo.dll`
