# Third-Party Notices & Attributions

Tuner builds on and incorporates data or libraries from the following open-source projects and acoustic datasets. We gratefully acknowledge their authors and licenses.

---

## Acoustic & Headphone Measurement Datasets

### SADIE II Binaural HRTF / HRIR Database (University of York)
- **Used for**: Embedded 14-channel 7.1 studio dummy-head HRIRs (`crates/tuner-core/src/dsp/ku100_71_48k.wav` derived from Subject D1 / Neumann KU100, and `crates/tuner-core/src/dsp/kemar_71_48k.wav` derived from Subject D2 / KEMAR) and Atmos Studio 3D binaural rendering (via `openjoc-sofa`).
- **Source**: Armstrong, C., Thresh, L., Murphy, D., & Kearney, G. (2018), *A Perceptual Evaluation of Individual and Non-Individual HRTFs: A Case Study of the SADIE II Database*, Applied Sciences, 8(11), 2029. University of York Audio Lab — <https://www.york.ac.uk/sadie-project/database.html>
- **License**: Creative Commons Attribution 4.0 International (CC BY 4.0) — <https://creativecommons.org/licenses/by/4.0/>

### AutoEq & Measured Headphone Targets
- **Used for**: Built-in parametric EQ correction presets in `crates/tuner-core/src/profile.rs` (including Soundcore Space Q45 targets measured by **oratory1990** on GRAS and **RTINGS** on Brüel & Kjær 5128, plus Sony, Apple, Sennheiser, and Bose targets).
- **Source**: Jaakko Pasanen, *AutoEq* — <https://github.com/jaakkopasanen/AutoEq>
- **License**: MIT License

---

## Open-Source Libraries (Rust Crates)

### TrueHD & Object Audio Metadata (`truehd`, `oamd`)
- **Version**: `truehd 0.9.0`, `oamd 0.1.3`
- **Source**: <https://github.com/truehdd/truehdd> / <https://github.com/truehdd/oamd>
- **License**: Apache License 2.0

### OpenJOC (`openjoc-api`, `openjoc-eac3`, `openjoc-container`, `openjoc-sofa`, `openjoc-render`)
- **Version**: `0.22.1`
- **Source**: <https://github.com/chyinan/OpenJOC>
- **License**: Apache License 2.0

### `matroska-demuxer`
- **Version**: `0.8.3`
- **Source**: <https://github.com/hasenbanck/matroska-demuxer>
- **License**: Zlib OR MIT OR Apache-2.0

### `egui` & `eframe`
- **Version**: `0.29.1`
- **Source**: <https://github.com/emilk/egui>
- **License**: MIT OR Apache-2.0

### `windows` / `windows-core` (Microsoft)
- **Version**: `0.58.0`
- **Source**: <https://github.com/microsoft/windows-rs>
- **License**: MIT OR Apache-2.0

### `ureq`, `sha2`, `image`, `serde`, `serde_json`, `anyhow`, `uuid`, `directories`
- **License**: MIT OR Apache-2.0 (see `Cargo.lock` for exact versions)

---

## Typography

### Inter Font Family
- **Source**: Rasmus Andersson — <https://rsms.me/inter/>
- **License**: SIL Open Font License 1.1 (OFL-1.1)

---

## DSP Standards & References
- **ITU-R BS.1770-4 (Annex 2)**: 4× oversampled 48-tap polyphase FIR true-peak measurement specification.
- **ISO 226:2023**: Normal equal-loudness-level contours (Fletcher-Munson dynamic loudness compensation).
- **RBJ Audio EQ Cookbook**: Robert Bristow-Johnson biquad filter design equations.
- **Meier / Bauer Headphone Crossfeed**: Acoustic nearfield ITD + head-shadow crossfeed topology.
