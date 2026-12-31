# GPUI Graph · Git Illustrations & Semantic Icon Catalog

This document summarizes the 28-key local Git & software illustration catalog (`gpui-graph-git-icons.v1`), its visual rules, provenance, deterministic resolution policy, and fallback guarantees.

## Visual Review Sheet

Regenerate from the single-source vector geometry in `crates/gpui-graph-history/src/icons/geometry.rs`:

```sh
PATH="$(dirname "$(rustup which rustc)"):$PATH" cargo run --locked -p gpui-graph-history --example sheet -- docs/git-illustrations-sheet.svg
```

![Git Illustration Review Sheet](git-illustrations-sheet.svg)

Both the generated review sheet above and the native GPUI renderer in [src/git_art.rs](../src/git_art.rs) consume the exact same `GlyphDrawing` vector IR (`48 × 48` viewBox, optical center `(24, 24)`, inset `[6, 42]`).

## Design Rules (§2 & §6)

- **Upright geometry**: Every glyph is drawn head-on without affine shear, decorative pseudo-3D, or tilt. The `terminal` frame keeps strictly horizontal top/bottom/title-bar lines and strictly vertical side walls.
- **Single silhouette**: Illustrations that carry their own frame (`terminal`, `selection`, `file`, `python`, `rust`, `folder`, `diff`, `decision`, `comment`, `proposal`, `review`, `clipboard`, `agent`, `build`, `dependency`, `deployment`, `storage`) never receive a second enclosing tile. Standalone symbols (`merge`, `branch`, `tag`, `revert`, `issue`, `reference`, `command`, `test`, `configuration`, `kubernetes`, `concurrency`) use a single continuous squircle boundary when placed on the canvas.
- **Full & Compact silhouettes**: Each of the 28 keys provides a Hairline-weight `Full` drawing for canvas nodes (`36–56` logical units) and a simplified, sturdier `Compact` drawing for list rows and search results (`12–20` logical units).
- **Monochrome & accessible**: All glyphs remain legible in monochrome across Light and Dark themes, expose readable accessible names (`Role::Image` + `aria_label`), and use an open-choice list with no checkmark for `decision`.
- **Constant bounds**: Hover, selection, focus, theme changes, and asset fallbacks never change outer layout bounds or move node ports/wires.

## Catalog & Provenance

| Family | Keys | Provenance & License |
|---|---|---|
| **Git (5)** | `terminal`, `merge`, `branch`, `tag`, `revert` | Original local upright vectors authored for GPUI Graph (MIT; Hairline visual language by Lucas Marques, see [LICENSE-Hairline.txt](../LICENSE-Hairline.txt)). |
| **Discussion (6)** | `issue`, `proposal`, `comment`, `review`, `decision`, `reference` | Original local upright vectors (MIT). `decision` intentionally omits any checkmark. |
| **Code (8)** | `file`, `python`, `rust`, `folder`, `diff`, `selection`, `clipboard`, `command` | Original local upright vectors (MIT). `python` and `rust` carry authored geometric monograms with no runtime font dependency. `selection` highlights one row inside a level window. |
| **Engineering (9)** | `test`, `build`, `dependency`, `configuration`, `deployment`, `kubernetes`, `storage`, `concurrency`, `agent` | Original local upright vectors (MIT). `kubernetes` uses original abstract hexagonal cluster geometry (no third-party logo). `agent` follows GPUI Graph's native upright agent motif. Utility UI controls elsewhere continue to use Lucide glyphs via GPUI Kit (`ThinIcons`). |

No runtime network calls, external artwork downloads, AI image generation, or model inference are used.

## Deterministic Resolution & Fallback

1. **Commits lens** (`icons::commit(&Snapshot, &Commit)`):
   - `parents.len() > 1` → `merge`
   - Explicit verified reversal link (`relation == "reverts"` in `Snapshot.links`) → `revert`
   - All other commits (including root commits and single-parent commits whose subject mentions `"Merge"` or `"Revert"`) → `terminal`
   - Refs resolve independently (`tag` / `branch`).
2. **Decisions lens** (`icons::evidence(&Evidence)` and `IconResolver::resolve`):
   - Curated `subject` → explicitly `selected` option (ignoring `rejected`) → unresolved `open_options` (`decision`) → explicit `binding` (authoritative type overrides generic `.yaml`/`.yml`, directory → `folder`, known extension → language/config glyph, unknown extension → `file`) → multiple equally relevant `subjects` (same family → family default, unlike families → `decision`) → record `kind` fallback (`issue`, `proposal`, `comment`, `review`, `reference`, `decision`).
   - Untrusted `title` wording is never matched (`"Authentication foundation"`, `"Improve Vim motion"`, and `"Evaluate possible Kubernetes alternatives"` all fall back to `decision`).
3. **Catalog-driven `IconResolver` (§9)**:
   - `CatalogIconResolver` contains zero hardcoded subject knowledge (it knows nothing about Kubernetes, Python, or Rust outside its supplied `GlyphCatalog`).
4. **Missing or malformed assets**:
   - Missing (`AssetHealth::Missing`) or malformed (`AssetHealth::Malformed`) catalog entries walk `entry.fallback_key → family default → decision` locally, reporting `FallbackReason::AssetUnavailable` or `FallbackReason::AssetMalformed`.
   - In `src/git_art.rs`, catalog updates invalidate and drop cached rasters immediately; if SVG rasterization ever fails, direct GPUI `PathBuilder` rendering paints the exact same `GlyphDrawing` inside unchanged bounds.
