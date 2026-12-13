# Discodex Beacon

![Beacon in light and dark settings](preview.png)

The top strip represents the screen edge. The orange center sits inside a D cut from the drop-down panel. Both orange elements stay visible in every two-color version.

## Choosing artwork

| Surface | File |
| --- | --- |
| Light page | `discodex-mark.svg` or `discodex-horizontal.svg` |
| Dark page or dashboard | `discodex-on-dark.svg` or `discodex-horizontal-dark.svg` |
| Centered layout | `discodex-stacked.svg` or `discodex-stacked-dark.svg` |
| Name alone | `discodex-wordmark.svg` |
| One ink | `discodex-mono-dark.svg` or `discodex-mono-light.svg` |
| Unknown background, Windows or browser | `discodex-icon.svg`, sized PNGs or the matching ICO |

Use signal orange `#FC4B15` for the rail and center. Use charcoal `#1B1C19` on light backgrounds and ivory `#FAF9F2` on dark ones. The system icon has an ivory backing so that the D remains visible on either taskbar theme. The 16 px export aligns the orange rail to two pixels.

Leave at least one rail height of clear space around the artwork. Use the standalone icon at 16 px or larger. Use the horizontal logo at 120 px or wider. Keep the proportions and transparent D intact. For printing in one ink, use the mono file so the letter stays open.

## Rebuilding in the repository

The editable master is `assets/brand/discodex-horizontal.svg`. Keep the `symbol` and `wordmark` groups. The lettering is outlined Geist at weight 730, licensed under the SIL Open Font License in `site/assets/fonts/Geist-OFL.txt`.

Run these commands from the repository root.

```powershell
npm install --prefix tools/brand --no-save --package-lock=false sharp@0.35.5
node tools/brand/build.cjs
cargo build --release
```

The generator writes SVGs, PNGs, the preview, the Windows ICO, the website icons and the generic sharing card. Cargo embeds the ICO and the dashboard image. When changing the shape, also update the inline symbols in the site templates and render the homepage sharing image in `site/assets/console-card.png`. The earlier concepts are design history.
