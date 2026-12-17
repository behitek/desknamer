# Demo capture (README GIF/MP4)

Records a **real** interaction with the rename panel and assembles the README
assets. No mockups: a headless browser (puppeteer) drives the app's live HTTP
API — typing, emoji picker, switching — via CDP screencast frames.

## One-time setup

```bash
npm install puppeteer        # any directory; points record.js at it via NODE_PATH
pip install pillow           # for assemble.py
```

## Regenerate

```bash
cargo build --release
DESNAMER_CONFIG=/tmp/desknamer-demo-config.json \
  ./target/release/desknamer simulate --port 8765 &

node record.js http://127.0.0.1:8765/ /tmp/frames      # GIF frames + panel.png
python3 assemble.py /tmp/frames assets/demo.gif /tmp/mp4frames
ffmpeg -y -framerate 12 -i /tmp/mp4frames/o%05d.png \
  -c:v libx264 -pix_fmt yuv420p -crf 23 -movflags +faststart assets/demo.mp4
cp /tmp/frames/panel.png assets/panel.png
```

Notes:
- Pillow merges consecutive identical GIF frames but sums their durations, so
  playback speed stays correct while the file stays small (~0.7 MB).
- The recording script selects-all (Ctrl+A) before typing, so it works whether
  or not a field already has a value.
