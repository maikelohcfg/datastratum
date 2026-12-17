# DataStratum brand

<img src="../apps/desktop/src/brand/datastratum-icon.svg" alt="DataStratum’s three slanted layers on a navy tile" width="64" height="64" />

The mark has three horizontal layers with slanted ends. From top to bottom, each layer steps left and gets shorter. Keep the proportions and spacing from the [single-color source](../apps/desktop/src/brand/datastratum-mark.svg).

Write the product name as **DataStratum**. When a short description is needed, use “One workbench for your databases.”

| Color | Value | Use |
| --- | --- | --- |
| Navy | `#14244A` | Launcher tile and light-mode rail |
| Cobalt | `#244EB6` | Workbench actions |
| Ice | `#BCD3FF` | Launcher mark and light-mode rail mark |

Use the [rounded launcher tile](../apps/desktop/src/brand/datastratum-icon.svg) for app icons, startup, the favicon, and project documentation. Use the three layers in one contrasting color wherever the surface already has a background. The workbench rail takes its mark color from the active theme. For other single-color uses, start with navy on light surfaces or ice on dark surfaces.

Display the launcher at 16 pixels or larger. <img src="../apps/desktop/src-tauri/icons/16x16.png" alt="DataStratum launcher at 16 pixels" width="16" height="16" />

## Update the artwork

Edit `datastratum-mark.svg` to revise the geometry. The generator centers that path on the launcher tile and uses the repository’s pinned Tauri CLI to render the native files. Run the following from the repository root after installing the frontend dependencies.

```sh
node scripts/generate-brand-icons.mjs
node scripts/generate-brand-icons.mjs --check
```

Check the updated icon at actual size, especially at 16 pixels. The [Tauri bundle configuration](../apps/desktop/src-tauri/tauri.conf.json) includes size-specific Linux PNGs, a macOS ICNS and a Windows ICO. The macOS and Windows files each contain several native sizes. Commit the source and regenerated files together.
