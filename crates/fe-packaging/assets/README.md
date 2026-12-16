# Fe: iron F and vertical GNU-horn master

`fe-logo-original.png` preserves the permanent untouched original master
(`1402x1122`, SHA-256
`f1f9a253f61f8490c252bcf764481c98047f8d427a6e1abdf101141fa38ebf2c`).
`fe-logo-cutout.png` is the full-resolution pixel-preserved transparent cutout
(`1106x843`) centered with stray background noise removed and used by
`fe-packaging`. `fe-logo.png` (`512x390`) is the compressed display image used
by both READMEs and `docs/pages/assets/fe-logo.png`.

All emblem and Dock icon variants live together in this directory for direct
inspection:

| Variant | File | Dimensions | Purpose |
| --- | --- | --- | --- |
| Original master | `fe-logo-original.png` | `1402x1122` | Untouched original transparent artwork master |
| Cutout master | `fe-logo-cutout.png` | `1106x843` | Full-resolution background-cleaned, tightly centered cutout |
| Display logo | `fe-logo.png` | `512x390` | Compressed PNG for README and `femacs.com` Pages |
| Dock icon (light preview) | `fe-dock-icon-light.png` | `512x512` | Raster preview rendered from `Fe.icon/Assets/Light.svg` |
| Dock icon (dark preview) | `fe-dock-icon-dark.png` | `512x512` | Raster preview rendered from `Fe.icon/Assets/Dark.svg` |
| macOS Dock source | `Fe.icon/Assets/Light.svg`, `Dark.svg` | Vector | Layered Icon Composer sources compiled by `actool` |

<p align="center">
  <img src="fe-logo.png" width="160" alt="Fe compressed cutout logo">
  <img src="fe-dock-icon-light.png" width="110" alt="Fe light Dock icon">
  <img src="fe-dock-icon-dark.png" width="110" alt="Fe dark Dock icon">
</p>
An ordinary upright F retains a light iron texture and rust
accents. The smaller right-hand sign follows a GNU horn pair rotated clockwise
into a vertical arrangement: two inward-facing returns, no added middle branch
and no animal face. The rounded central shoulder strengthens the e reading at small sizes
without an added horizontal bar. Preserve the original PNG and its provenance.

A built-in image-generation edit produced the original master. Keep the
original bytes untouched in `fe-logo-original.png`; never regenerate artwork
when updating cutout framing or compressed exports. The separate
`Fe.icon` package holds the user-approved fog-silver and gunmetal Dock variants.
Their matching geometric paths trace the original alpha outline. Vector shapes
retain selected rust accents. Xcode compiles the package into appearance-specific
bundle artwork from the checked-in sources.

## Reference and attribution

The user supplied the GNU horn shape from the
[modern-nuvola preview](https://github.com/d12frosted/homebrew-emacs-plus/tree/master/community/icons/modern-nuvola).
Its metadata identifies David Vignoni and links to
[Nuvola apps emacs vector.svg](https://commons.wikimedia.org/wiki/File:Nuvola_apps_emacs_vector.svg).
That source credits David Vignoni and vector adaptation by Plot Citizen and
is published under LGPL-2.1-or-later; its license notice remains at the source
page and [license text](https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html).
This project's adapted artwork is distributed under GPL-3.0-or-later, as stated
in the repository license. Changes: isolate and vertically arrange the horn
concept, omit the animal face, add the separate F, and render iron/rust material.

## Edit recipe

Use the supplied horn pair as the contour reference. Rotate it clockwise so
one horn sits above the other, with both tapered tips returning toward the
right-hand middle. Keep exactly two horns and no separate middle stroke, curl
or head. Place this smaller sign beside the upright F. Retain restrained gray
iron, visible orange-red oxide, shallow volume and a transparent background.
