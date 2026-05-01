# Maintenance scripts

One-shot dev tools. **Not part of the cargo build.**

## build-icons.mjs

Stitches the SVGs from `lucide-static` into `crates/easy-charles-proxy/src/web/icons.svg`
(one SVG sprite, referenced from the frontend via `<use href="#ic-...">`).

Run only when adding new icons; commit the output. CI does not need Node.

```bash
npm install --no-save lucide-static@1
node scripts/build-icons.mjs > crates/easy-charles-proxy/src/web/icons.svg
```

To add an icon: edit the `ICONS` array at the top of `scripts/build-icons.mjs` and re-run.
