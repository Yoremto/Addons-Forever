# AF-UI2 visual-review frames

Evidence frames from the AF-UI2-REVIEW visual design pass, shipped on branch `af-ui-v1`.
Real pixels: a software-render harness compiled the product's UI modules at tip `b40f287`
and drove the genuine `AppGui::logic`/`App::ui` passes headless through egui 0.37,
tessellated and rasterized at true `pixels_per_point`.

Harness caveat: the render host has no OS icon fonts, so icon-glyph slots (spinner,
check, info, warning, globe) appear as tofu boxes in these shots. The product ships the
icons on Windows/macOS.

Before (finding evidence, at `b40f287` — all fixed by the ARC-64 polish tier and
ARC-92 review fixes, QA-verified per-item):

| Frame | Shows |
|---|---|
| `list-filter.png` | P1-1 frame 0: filter active, list rendered |
| `filter-empty-1frame.png` | P1-1 frame 1: correct empty copy; frame 2+ dropped the store (fixed `e7da156`) |
| `flow-banner.png` | P1-2: flow banner label clipped mid-glyph at the panel edge (fixed `29ec3b2`) |
| `modal-remove.png` | P1-3: no scrim, destructive verb equal to Cancel (fixed `1de1db5`) |
| `settings.png` | P1-4: Save row below the fold, unreachable (fixed by the pinned Save bar) |
| `discover-results.png` | P2-4: Discover `Web` collapses to `W…` at ≤1200 pt (fixed in the P2 sweep) |

After / closure (the R-1 + R-2 pixel closures of the shipped tree):

| Frame | Shows |
|---|---|
| `r1-list-820-100px.png` | R-1: 820 pt floor @100 % — every column present, mid-string ellipsis, no verb clip |
| `r1-list-1360-100px.png` | R-1: Comfortable density at the documented threshold, chip slot funded |
| `r1-list-1080-150px.png` | R-2: 150 % OS scale — crisp text, pixel-crisp art (nearest sampling) |
| `r1-list-1920-200px.png` | R-2: 200 % OS scale — zero blur, integer-scaled chrome, doubled row grids |
| `list-updates.png` | Update badge + per-row state vocabulary, dark theme |
| `list-light.png` | Light theme parity |

Source of truth: the `visual-review` document on the AF-UI2-REVIEW task (full 54-frame
set, per-finding specs and wireframes).
