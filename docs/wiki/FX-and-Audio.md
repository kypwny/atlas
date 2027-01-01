# Workspace 4: FX & Audio (`Ctrl+4`)

The **FX & Audio** workspace pairs a live 3D particle/effect stage with a multi-format sound explorer and audio-synced visualizer.

![Atlas FX & Audio Workspace showing loaded sound waveform and metadata](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-fx-audio.png)

## Effects Player

![Atlas FX & Audio Workspace — 3D Effects Player](https://raw.githubusercontent.com/kypwny/atlas/main/docs/images/workspace-fx-player.png)

- Browse and play `FxEffectDef` / IW7 `ParticleSystemDef` effects across CoD4, WaW, MW2, BO1, MW3, BO2, CoD Online, Ghosts, and Infinite Warfare.
- Real Rapier3D ground collision/bounce, child-effect spawning, playback speed control, repeat loop, and headless frame sequence rendering (`atlas --fxrender`).

## Sound Explorer
- Play and export loaded zone sounds and streamed `.iwd` / `.pk3` / `soundfile*.pak` (FLAC) / `.sabs`+`.sabl` sound banks to `WAV`, `FLAC`, or `OGG`.
- Real-time **Waveform**, **Spectrogram**, **Spectrum**, and **Loudness** modes with metadata inspection (codec, sample rate, channels, peak/RMS dB, centroid).
