# Zedis UI Design Standards (gpui-kit)

Normative for `src/views/`, `src/components/` and `crates/zedis-ui/`, aligned with `gpui-kit 1.2.0` (`gpui-component 1.2.0` / `gpui-base 1.2.0` / `gpui 0.3.0` / `gpui-fast 0.1.25`). Distilled from the vendored gpui-kit Design Guides (`.claude/skills/gpui-kit-design-guides/`) and the Native Shell Design Guides (<https://nsh.dev/docs/design-guides.md>), adapted to Zedis: one desktop idiom shared by the desktop app and the web build (pointer + keyboard, compact controls, persistent navigation). Mobile, TUI, sound, springs and shaders from NSH do not apply.

`AGENTS.md` holds the must-follow summary; this file holds the component selection matrix, `gpui-kit 1.2.0` technical rules, design tables, finishing checklist, and the dated audit baseline. When they disagree, fix this file and `AGENTS.md` together.

## 1. Foundations: the UI layer

Zedis has three layers, and features compose from the top down—always reach for `gpui_kit::component` (and `gpui_kit::base` when not re-exported) first:

| Layer | Owns | Examples |
| --- | --- | --- |
| `gpui_kit::component` (+ `gpui_kit::base`) | Behavior, focus, keyboard, base look | `Button`, `ButtonGroup`, `DropdownButton`, `Input` (+ `.list()`), `Textarea`, `Editor` (+ `GutterStyle`, folding), `NumberInput`, `Select`, `Combobox`, `Switch`, `Checkbox`, `Radio`/`RadioGroup`, `Calendar`/`DatePicker`/`TimeField`, `DataTable`, `List`, `Tree`, `VirtualList`, `DescriptionList`, `Diff`, `Dialog`, `Sheet`, `Popover`/`PopupMenu`/`DropdownMenu`/`Tooltip`/`HoverCard`, `Command`, `Tab`/`TabBar`, `Badge`, `Tag`, `Kbd`, `Empty`, `Skeleton`, `Spinner`, `Progress`, `Alert`, `Separator`, `Clipboard`, `LiveRegion`, `Resizable`, `Scrollbar`/`ScrollbarPlacement`, `Toolbar`, `Chart`, `TextView`, `gpui_kit::base::SelectableText` |
| `crates/zedis-ui` | Target-agnostic styled widgets | `ZedisCard`, `ZedisDialog`, `ZedisForm`, `ZedisTextTable` (`fitted_table`), `ZedisDivider`, `ZedisSelect`, `ZedisSkeletonLoading`, `ZedisPanelHeader` (`panel_header`), `ZedisStatChip` (`stat_chip`), `help_popover`, `ZedisAboutPage` |
| `src/components/` | Redis-domain widgets | `KeyTypeBadge`, `ZedisKvDelegate` (`ZedisKvTable` / `kv_delegate`) |

- **Limited API.** A widget exposes what varies by meaning: `variant`, `Sizable` size, states (`selected`, `disabled`, `loading`), slots (label, icon, children) and events. Its colors, radii, paddings, hover and focus live inside it. Callers pass layout only (`w`, `flex_1`, alignment, margins).
- **A missing look becomes a variant first.** When a feature needs a look the layer lacks, add a variant, size or helper there, then use it. A missing color role becomes a theme-derived function in `src/helpers/color.rs` (like `card_background`), never a literal at the call site.
- **Extract on the second use.** Panel header (back button, title, trailing actions, one hairline), filter bar, stat chip, `Text | Tree` switch, status line and empty state are shared patterns: the second view that needs one extracts it.
- **No hand-built controls.** Never build a button, toggle, tab or menu from `div().on_click(...)`. The one exception is a virtualized row container inside `uniform_list` / `List`, which still owes hover, selected, keyboard and a domain `ElementId`.

### Component selection rules (use `gpui-kit` first)

Check `gpui_kit::component::*` (and `gpui_kit::base::*`) before using `crates/zedis-ui`, and only use `crates/zedis-ui` or `src/components/` when the domain/layout wrapper adds real app semantics (documented below). Hand-rolling `div` UI when a kit component fits is forbidden.

| UI need | Prefer `gpui_kit` first | Justified `crates/zedis-ui` or `src/components/` wrapper | Do not hand-roll |
| --- | --- | --- | --- |
| Actions, segmented switches, toolbars | `Button`, `ButtonGroup`, `DropdownButton`, `Toolbar` / `ToolbarGroup` | `ZedisPanelHeader` (`panel_header`) for wrapping panel headers (`px_3`, `border_b_1`) | `div().on_click(...)` buttons/tabs/sort headers; icon buttons missing `.tooltip(...)` + domain `ElementId` |
| Single-line text & autocomplete | `Input`, `Input::list(&Entity<ListState<D>>)` for completions | — | `EditorState` for non-LSP single-line suggestions (reserve `Editor` + `CompletionProvider` for semantic LSP completions) |
| Code, structured text & copyable prose | `Editor` (`GutterStyle`, folding, `active_line_only_when_focused`), `Textarea`, `gpui_kit::base::SelectableText` | — | Unselectable `Label` dumps for multi-line/copyable text; `.disabled(true)` for read-only values (use `InputEvent::Change` snap-back) |
| Pickers & boolean/choice inputs | `Select`, `Combobox`, `Switch`, `Checkbox`, `Radio`, `RadioGroup` | `ZedisSelect` (lightweight `usize`-indexed string lists) | Custom clickable `div` toggles or picker rows |
| Date & time inputs | `Calendar`, `DatePicker`, `TimeField` (all `jiff::civil`) | — | Raw `InputState` clock strings with custom parsers; `chrono` types |
| Tables, lists & key-value summaries | `DataTable`, `List` / `ListItem`, `Tree`, `VirtualList`, `DescriptionList` | `ZedisTextTable` (`fitted_table`: ring buffer, 3-mode sort, proportional `.fills()`, hover copy); `ZedisKvDelegate` (Redis collection editing) | Fixed-`px` `h_flex` key-value rows (`DescriptionList` fits) or unvirtualized scrolling tables |
| Dialogs, drawers, menus & popups | `Dialog`, `Sheet`, `Popover`, `PopupMenu`, `DropdownMenu`, `Tooltip`, `HoverCard`, `Command` | `ZedisDialog` (alerts with `.show_cancel(true)`, Cancel-first `.danger()` focus, bodyless focus wiring); `help_popover` | Hand-positioned `div` popups; inline `Input`s in `ZedisDialog` (use a view entity) |
| Forms | `Form` (`v_form` / `h_form` / `field`) | `ZedisForm` (conditional visibility, `fill_height()`, dialog footer hoisting, TSV paste) | Hardcoded window-minus-chrome height math when `fill_height()` + `fill()` works |
| Status pills, badges & metric chips | `Tag` (inline pills/chips), `Badge` (`.dot()` / `.count()` corner overlay on icons/avatars) | `KeyTypeBadge` (`.plain(true)` in tree, mono pill in header); `ZedisStatChip` (`stat_chip`, candidate to delegate styling to `Tag`) | Custom `rounded_full` / `border_1` status `div` pills or dots |
| Keyboard shortcut keycaps | `Kbd` on native desktop | `humanize_keystroke` (`uses_command_key()`) while `wasm32` needs runtime Apple-keyboard detection | Hand-styled keycap `div`s on desktop; remember `Kbd::format` uses compile-time `#[cfg(target_os = "macos")]` (wrong on `wasm32`) |
| Empty states, loading & progress | `Empty` (`EmptyHeader`, `EmptyMedia`, `EmptyTitle`, `EmptyDescription`, `EmptyContent`), `Skeleton`, `Spinner`, `Progress` | `ZedisSkeletonLoading` | Custom centered empty `v_flex` panels or `div().rounded_full()` progress bars |
| Inline notices & warnings | `Alert` (`Alert::info` / `warning` / `error`, `.on_close`) | — | Custom `theme.warning` / `danger` / `muted` `h_flex` banners |
| Diffs | `Diff` (`DiffState`, `DiffFile::excerpts`, `DiffSpanHighlight`, `on_text_*`) | — | Custom `Label`-per-line diff lists |
| Splits, cards, dividers & scrollbars | `h_resizable` / `v_resizable`, `Separator`, `Scrollbar` (`ScrollbarPlacement`), `DockSkin` | `ZedisCard` (connection/action cards), `ZedisDivider` (auto-interleaved cluster dividers) | Manual `w(px(1.))` / `h_px()` hairline `div`s |

### `gpui-kit 1.2.0` & `gpui 0.3.0` technical rules

- **Blanket `IntoElement` on `Element` (`gpui 0.3.0`):** `pub trait Element: 'static + Sized` drops `IntoElement` as a supertrait and provides `impl<T: Element> IntoElement for T`. Never write a manual `impl IntoElement for MyElement` (`E0119`); `#[derive(IntoElement)]` for `RenderOnce` stays valid.
- **`jiff::civil` replaces `chrono` (`gpui-component 0.11.0+`):** `calendar::Date` wraps `jiff::civil::Date` (`first_day_of_week` defaults to `jiff::civil::Weekday::Sunday`), `date_picker::DateTime` wraps `jiff::civil::DateTime`, and `TimeFieldState` / `TimeFieldEvent::Change` use `jiff::civil::Time` (formatted with `.strftime(...)`).
- **Non-generic `Path`, `FillOptions`, & `WindowBounds::centered` (`gpui 0.3.0`):** `gpui::Path` is non-generic (`PathBuilder::build(self) -> Result<Path, Error>`); `FillOptions` has only `pub fill_rule: FillRule` (`tolerance` removed — call `PathBuilder::fill()` directly); `WindowBounds::centered` takes `(display_id: Option<DisplayId>, size: Size<Pixels>, cx: &App)`.
- **`Input` suggestions & `Editor` `GutterStyle` / folding (`0.11.0+`):**
  - `Input::list(&Entity<ListState<D>>)` shows a native suggestion popup under single-line `Input` while focused and editable (`Enter` emits `InputEvent::PressEnter` until `Down` highlights an item).
  - `Editor::gutter_style(GutterStyle)` customizes `with_gap`, `with_line_number_color`, `with_active_line_number_color`, `with_line_number_font_family`, and `with_line_number_font_size` while keeping `Editor`'s built-in line-number reserve (`MAX_LINE_NUMBER_DIGITS = 9` in `gpui-base`).
  - `EditorState::active_line_only_when_focused(bool)` / `set_active_line_only_when_focused` suppresses inactive-pane line highlights.
  - Public folding on `EditorState` (and `InputState`/`TextareaState` via the underlying `gpui_kit::base::input::InputBaseState`, active in code-editor mode): `set_folded(start_line, folded, cx)`, `fold_all(cx)`, `unfold_all(cx)`, `fold_at_level(level, cx)`, and `fold_candidates()`.
- **Left/top `Scrollbar` (`ScrollbarPlacement`):** `Scrollbar::placement(ScrollbarPlacement::{BottomRight, BottomLeft, TopRight, TopLeft})` and `InputState`/`TextareaState`/`EditorState::scrollbar_placement(...)` / `set_scrollbar_placement(...)` allow left/top scrollbars when layout calls for them (default trailing edge stays `BottomRight`).
- **New `0.11.0`–`1.2.0` rules & capabilities:** `0.11.0`: `Diff::span_highlights`, `DiffFile::excerpts(path, parts)`, `Diff::{on_text_hover, on_text_click, text_cursor}`, `gpui_kit::base::SelectableText::{reveal_range, on_reveal}`, `Button::aria_expanded(bool)`, `ResizableState::is_resizing()`, `DockSkin::set_split_divider_line_visible(bool, cx)`, `Presence` returning `PresencePhase::Absent` immediately when closed on first sample. `0.12.0`: `PopupMenuItem::danger` / `accessibility_label`, `Popover::boundary`, `Kbd::label`, `Switch::label_side`, `ButtonCustomVariant::hover_foreground`, `LiveRegion` (screen-reader announcements), `Editor` `LineDecoration` / `SpacerProvider` / `hit_test` / `context_menu_hit`, `<InputMode as InputModeKind>::Extras = TextareaExtras`, and `Dialog` focusing the first control on open + conditional focus restore on close. `0.13.0`/`1.0.0`: `App::open_window` / `AsyncApp::open_window` are async with `'static` builders returning `Task<Result<...>>` (`.detach_and_log_err(cx)` or await; `TestAppContext::open_window` stays synchronous); `open_dialog` / `open_alert_dialog` return `DialogId` (`close_dialog_by_id`); `tree-sitter 0.27` is required; `IconName` is `#[non_exhaustive]`; `Colorize::mix` weights `other` across all channels; `Sheet::title` takes `'static`; `RadioGroup` preserves child radio IDs; icon-only `Button::tooltip` becomes `.label()` (not `.description()`); `ScrollDelta::pixel_delta(...)` handles `gpui-fast 0.1.23+`'s `ScrollDelta::Pages` uniformly; `Button::active`, `Field::error`, `TextView::on_selection_change`, `ElementExt::contain_text_selection`, `InlayHintProvider`, whole-word search, and auto scroll-to-focus on keyboard navigation. `1.1.0` / `gpui-fast 0.1.24`: Windows `gpui-fast-windows` post-first-frame lost-wakeup fix (`!presentable` `discard_request`). `1.2.0` / `gpui-fast 0.1.25`: window-scoped `DialogId`, `Select`/`Combobox`/`ListDelegate::variable_item_height`, `ToggleSearchRegex`, `Accordion::accessibility_label`, `RadialBarChart`/`ScatterChart`, and `Diff::full_width`.
- **Engine split (`gpui-kit/x11`, `web-threads`, `gpui-fast 0.1.25`):** `gpui-kit` keeps the `gpui-pre` feature name for compatibility, selecting official `gpui =0.3.0`, and disables `web-threads` in Zedis so `zedis-web` compiles on stable Rust. `--no-default-features --features gpui-fast` builds against `gpui-fast 0.1.25` without compiling official `gpui`. Linux keeps `x11` beside `wayland` (`omit x11` for Wayland-only).
- **UI integration testing (`TESTING.md` / `gpui_kit::test`):** Place `.test_support()` before `.track_focus(&handle)` on custom controls and forward public `track_focus` on wrappers (`native_parts_forward_their_public_focus_binding`). `Input`/`Textarea`/`Editor` project component IDs to their native editor (`window.find(id)` reads role/label/value/focus while `find_by_label`/role queries enumerate native owners once). Use `find` / `try_find` / `within`, immutable `ElementSnapshot` (re-query after actions), `press` (commands) vs `input` (text), `click_at` for clipped targets, `render_frame` + `wait_for` for deferred effects, and reduced motion (set by `test_support::init_ui(cx)`).

## 2. Hierarchy and emphasis

- Few levels: panel title → section title → body → muted metadata → control labels.
- Build hierarchy with size, weight, spacing and hairlines before color or containers. Never nest a card inside a card; most regions need only a background, one hairline and spacing.
- **Emphasis is a budget.** One focal point per surface. If everything is colored, badged, bold or boxed, nothing reads as important. Review with accent color mentally removed: the task, the current selection and the next action must still be obvious.
- Badges are for short states, counts and classifications; keep most neutral (`KeyTypeBadge::plain`). Semantic colors only for their meaning.
- `Alert` is for exceptional information that needs attention now, not a decorated container for tips; prefer muted inline text.

## 3. Tokens

### Color roles (`cx.theme()`)

| Role | Tokens |
| --- | --- |
| Main surface and text | `background`, `foreground` |
| Named surfaces | `popover` / `popover_foreground`, `sidebar`, `title_bar`, `group_box`, `card_background(cx)` |
| Supporting text and fills | `muted`, `muted_foreground` |
| Principal commit / selection emphasis | `primary`, `primary_foreground` |
| Quiet emphasis | `secondary`, `accent` (+ `_foreground`) |
| Hover wash | `list_hover`, `table_hover` |
| Selected row / item | `list_active`, `table_active`, `tab_active` |
| Zebra | `table_even` |
| Meaning only | `danger`, `warning`, `success`, `info` |
| Data series | `chart_1` … `chart_5` |
| Structure and interaction | `border`, `input`, `ring`, `selection` |

No raw hex, `rgb(...)` or `hsla(...)` in views. Data palettes whose color *is* the data (key-type colors, tag colors, chart series beyond the theme, hex-dump address color) live in one helper each and must be checked in light and dark. Never assume foreground is black or background is white.

### Radius

- `theme().radius` for controls and popups, `theme().radius_lg` for containers that hold controls; small parts (tags, checkboxes) take a tighter step.
- Nested shapes are concentric: inner ≈ outer − gap. `rounded_full` only for intentional circles and pills; a tooltip or small button never becomes a capsule by accident.
- A radius governs the whole surface: child backgrounds, selection fills and scrolled content stay inside it (give children their own radius or clip with `overflow_hidden`, without clipping focus rings).
- A segmented `ButtonGroup` is one silhouette: only the outer corners are rounded, one divider per boundary.

### Typography

- At most three or four sizes and two weights per screen, from `text_xs` … `text_xl`; nothing below `text_xs` for reading.
- UI font for labels and prose. `get_mono_font_family()` only for Redis keys, values, commands, scripts, metrics, ids and shortcuts. Bold needs a concrete family (see GPUI Gotchas).
- Secondary text uses `muted_foreground`, not a smaller size alone. Comparable numbers are end-aligned in the mono font so digits line up.
- Long text truncates or wraps on purpose, with a recovery path (tooltip, copy button, open in editor).

### Spacing and the rem scale

GPUI Component makes the theme's base font size the window's `rem`, so `gap_*`, `p_*`, `h_*`, `w_*`, `size_*` and `text_*` follow Settings' UI font size. Choose a gap by what the two things mean to each other:

| Relationship | Helper | Default | Examples |
| --- | --- | --- | --- |
| Optical correction | `gap_0p5` | 2 | icon baseline nudge |
| Parts of one control | `gap_1` | 4 | icon + label in a menu row, title + description |
| Closely related controls | `gap_2` | 8 | toolbar buttons, dialog actions |
| One content group | `gap_3` | 12 | compact form rows, panel content spine (`px_3`) |
| Groups in one section | `gap_4` | 16 | panel padding, form groups |
| Separate sections | `gap_6` | 24 | major blocks of an inspector |
| Region boundary | `gap_8` | 32 | empty-state breathing room |

- Inside before outside: a component's padding is the component's; the gap between components is the parent's. No doubled insets.
- Equal gaps mean equal relationships; a title is closer to its description than to the next section.
- **No `px(...)` for spacing, type or ordinary control geometry.** Audited exceptions only: 1px hairlines, `uniform_list` fixed row heights, persisted or minimum pane widths, bitmap / chart / map geometry, window chrome insets. A literal that is an exception gets a short comment saying why.

## 4. Layout, proportion and alignment

- Stable shell: sidebar → key tree → content → status bar. Panels open in the content area; they do not re-arrange the shell.
- Master–detail starts near one-third / two-thirds with the detail taking the surplus. Every major region has a minimum, a comfortable default and a max; user-resized splits persist and are clamped to the current window (the kv-table entry panel is the reference).
- Elevation explains stacking, not importance: only floating layers (popover, menu, dialog, notification) get shadows. Base regions are separated by background and hairlines. Do not put a shadow on every card.
- Alignment spines: sibling bands (panel header, filter bar, list/table, footer, empty state) share one leading and trailing inset (`px_3`). Nested levels return exactly to the parent spine.
- Repeated rows keep fixed lanes for icon/badge, identity, metadata, numbers and trailing actions; a missing badge never moves the label (center icons in a fixed slot). Mixed text sizes in a row align by baseline; icons and text by center line.
- `justify_between` only when both sides truly own opposite edges.
- A hairline is drawn once, by the boundary owner. A scrollbar belongs to the region that scrolls, at its trailing edge: pad the content, not the scroll view.

## 5. Components and interaction states

### Component standards

- **Follow the §1 component selection rules.** Prefer `gpui_kit::component::*` (and `gpui_kit::base::*`) over custom `div` chrome: `Tag` for inline pills/chips, `Badge` (`.dot()` / `.count()`) for icon/avatar corner overlays, `Alert` for inline/closable banners, `Separator` (or `ZedisDivider` for interleaved clusters) for hairlines, `Toolbar` / `ToolbarGroup` inside `ZedisPanelHeader` when arrow-key navigation across button groups is helpful, `Input::list(&ListState<D>)` for single-line autocomplete, and `Kbd` for desktop shortcut keycaps (noting `Kbd::format` uses compile-time `#[cfg(target_os = "macos")]`, so browser builds on macOS still fall back to `humanize_keystroke` via `uses_command_key()`).
- **One size per band.** Every `Button`, `ButtonGroup`, `Input`, `Select` and `DropdownMenu` trigger in one toolbar, header or filter row shares one `Sizable` step so heights, text, icons and center lines agree. Because Zedis sets `1rem = 14px`, default `Medium` (`h_8` = `28px`) is the standard step for toolbars, headers, and filter rows containing `Input` or `Select` (and for dialog inputs, matching `ZedisForm`), with sibling buttons in that row also at `Medium`; buttons nested inside an `Input`'s `.prefix(...)` / `.suffix(...)` use `.small()` (`h_6` = `21px`), while `.small()` / `.xsmall()` are reserved for compact secondary sub-bars (such as the `bytes_editor` format / View-as strip) or dense inline matrix cells.
- **Icon buttons** are square at the band's size, one size per group, each with `.tooltip(...)` and a domain `ElementId`.
- **Disclosures & triggers.** Set `.aria_expanded(open)` (alongside `.selected(open)` where appropriate) on `Button` triggers that control popovers, menus, or collapsible sections.
- **One popup surface.** Use gpui-kit's `Popover`, `PopupMenu`, `DropdownMenu`, `Select`, `HoverCard`, and `Tooltip`; never approximate one with an absolutely positioned `div` and hand-picked border/shadow.
- **Inputs and their lists share padding**, so text in a field and in its dropdown starts on one line.

### Action hierarchy

- At most one `.primary()` per decision surface: the commit that `Enter` submits. Toolbar and panel commands (`Search`, `Refresh`, `Add`, `Export`, `Open`, `Run`) are `.outline()` or `.ghost()`.
- Destructive commits use `.danger()` / `views/danger_confirm.rs`, labeled with the verb.
- `Button` for every in-app action and route switch; `Link` only for external URLs and `mailto:`.

### States every control is designed for

| State | Treatment |
| --- | --- |
| Rest | Clear affordance without noise |
| Hover | Quiet wash (`list_hover` / `table_hover` / ghost hover), weaker than selected; no size, weight, padding or layout change |
| Pressed | Visible within the click, stronger than hover |
| Open | A trigger stays visibly selected while its menu or popover is open |
| Focus-visible | Ring outside the border, never clipped by a tight `overflow_hidden` |
| Selected | Surface fill (`list_active`, `.selected(true)`, `tab_active`), never a leading `border_l` stripe. The key tree's tag-color edge is data, not selection |
| Disabled | No hover or press; a tooltip with the reason when it is not obvious |
| Loading | Keeps the control's size; `Button::loading(true)` needs an `.icon(...)` |
| Error | What happened and how to recover, next to the control |

### Pointer and command surfaces

- Default arrow cursor for buttons, rows, tabs and menu items; the pointing hand only for links and link-like content.
- Frequent actions stay visible. Region overflow goes in a `DropdownMenu`; object actions in a context `PopupMenu`, also reachable from a toolbar, menu or keyboard. Hover-revealed icons are only shortcuts to commands available elsewhere.

## 6. Overlays and feedback

- Pick the smallest surface: tooltip → popover → menu → notification → dialog → danger confirm → sheet.
- A tooltip supplies missing meaning (icon-only control, hidden shortcut, ambiguous scope); it does not repeat a visible label.
- Do not stack overlays (dialog chaining follows the `ZedisDialog` gotcha). `Escape` closes the topmost layer and focus returns to its trigger.
- Every overlay or footer action names an object the surface actually shows and a scope; hide inapplicable actions or disable them with a reason.
- Notifications are for asynchronous status. Skip a success toast when the result is already visible.

## 7. Motion

Motion explains change; it is never ambient decoration and never required to understand state.

- **Prefer built-in motion** from gpui-kit (`Tab` indicator, `Sheet`, `Progress`, `Skeleton`, `Presence` — which in 0.11.0 returns `PresencePhase::Absent` immediately when closed on first sample) before hand-rolled animation.
- **API:** `gpui::AnimationExt::with_animation(id, Animation::new(duration).with_easing(...), |el, delta| ...)` with easings such as `ease_in_out` and `ease_out_quint()`; check `cx.reduce_motion()` and render the end state at once when it is true.
- **Tokens, not literals.** When the first hand-rolled animation is needed, define the tokens once in `src/helpers/motion.rs` and use only them:

| Token | Duration | For |
| --- | --- | --- |
| `INSTANT` | 120 ms | hover wash, color change |
| `FAST` | 180 ms | press, control state |
| `BASE` | 240 ms | selection moving, glyph swap, a surface leaving |
| `SLOW` | 360 ms | a menu or dialog opening, a reveal |

  Ease-out entering, ease-in-out between two places, ease-in leaving; leaving is faster than entering; desktop pointer feedback stays under 200 ms.
- Animate color and opacity, not width/height; a layout change glides only when it is the user's own action (collapsing a pane), otherwise it jumps.
- Give each animation a stable `ElementId` keyed by the state it reflects (an epoch), so a re-render does not restart it. Never animate cells that tick with data (metrics, monitor feed, recycled key-tree rows).
- A continuous preview stays put: while the pointer moves among related targets, update content in place instead of fading out and back in.
- **Motion inventory.** For a new panel or a redesigned screen, list its state changes (hover/press, a moving selection, arriving content, an overlay opening or closing, loading, live data) with the tool and token, or `none` with a reason, in the change summary.

## 8. Data-heavy views

- Virtualize every collection that can grow (`uniform_list`, `List`, `DataTable`, `ZedisKvTable`, `ZedisTextTable`); keep per-row state in data keyed by domain id, never in per-row entities.
- Use `DescriptionList` for multi-field key-value summary grids instead of fixed-`px` `h_flex` rows.
- Keep headers and the identity column (the key) stable; truncate long keys with a recovery path.
- Distinguish focus, hover, active row and multi-selection; preserve selection by key across filtering and reordering.
- Keep sorting and filtering visible and reversible; use progressive disclosure for secondary columns and inspectors.
- A table compares consistent fields, a list scans heterogeneous items, a tree shows real hierarchy; never use a complex layout as decoration.
- Structured values (multi-line text, code, JSON) render in a read-only `Editor` (highlighting, line numbers, `GutterStyle`, folding via `fold_all`/`unfold_all`/`fold_at_level`/`set_folded`, `active_line_only_when_focused`, search; edits snapped back on `InputEvent::Change` instead of dimmed `.disabled(true)`), paired with `ZedisJsonTree` behind a `Text | Tree` `ButtonGroup` when JSON-shaped. Copyable plain-text output (such as diagnostics or `DOCTOR` prose) uses `gpui_kit::base::SelectableText` (`reveal_range`) or a read-only `Editor` — never an unselectable `Label` dump.
- Render diffs through `gpui_kit::component::diff::Diff` (`DiffState`, `DiffFile::excerpts`, `DiffSpanHighlight`, `on_text_hover`/`on_text_click`/`text_cursor`) and progress/share bars through `Progress`; render date/time inputs through `Calendar`, `DatePicker`, and `TimeField` (`jiff::civil`).
- Design all content states using `Empty` (`EmptyHeader`, `EmptyMedia`, `EmptyTitle`, `EmptyDescription`, `EmptyContent`) for empty/disconnected states (with the next action), `Skeleton` / `ZedisSkeletonLoading` / `Spinner` for Loading (only while actually waiting; a skeleton only when the shape is known), `Alert` / inline recovery for Error (cause + recovery), and Truncated / Long states.

## 9. Interface language (all 8 locales)

- Nouns for destinations and objects (`Keys`, `Clients`, `Slow Log`), verbs for commands (`Save`, `Export`, `Copy`), short phrases for states (`Offline`, `Read-only`). No wrappers such as `Management`, `Module`, `Function`, `Operation` unless they name a real concept. Let context carry context: inside Settings, `Appearance`, not `Appearance Settings`.
- English uses sentence case. Labels, buttons, tabs, menu items and placeholders take no final period; full sentences do. No exclamation marks in routine messages. Chinese sentences use full-width punctuation; short Chinese labels take none.
- Append `…` (one character) to a command that opens a dialog or needs more input (`Export…`, `Rename…`); not to commands that run at once.
- Confirmations: the title names the decision (`Delete "user:1"?`), the body adds only scope, consequence or recovery, the actions are `Cancel` and the result verb (`Delete`). Never "Are you sure…", "successfully", or a generic `Warning` / `Confirm` title when the condition can be named.
- Errors say what happened and the next step (`Couldn't connect. Check the host and port.`), not a bare code.
- Write each locale as natural interface language rather than translating the English shape; keep one product lexicon across toolbar, menu, dialog, palette and docs. Redis commands, key types and API identifiers keep their original form, in the mono font.

## 10. Finishing checklist

Run on every screen the change added or touched, in **light and dark**, at the **minimum window width** and at a **larger UI font size**. Report each group as passed or what was fixed; say explicitly when visual inspection was not possible (recipes: `~/.gemini/projects/zedis/memory/desktop-ui-click-test-recipe.md`, `verify-web-canvas-headless-chrome.md`). Behavior tests prove behavior, not the look.

- **Radius:** theme radii only; concentric nesting; no accidental pills; fills stay inside corners.
- **Typography:** ≤ 3–4 sizes, ≤ 2 weights; mono only for data; muted secondary text; deliberate truncation.
- **Spacing:** scale helpers only; gaps grow with relationship distance; no doubled insets; no unaudited `px(...)`.
- **Alignment:** shared spines; fixed row lanes; baselines and center lines; one hairline per boundary; scrollbars at the trailing edge.
- **Color and surfaces:** tokens only; one primary per surface; scarce badges and alerts; shadows only on floating layers.
- **Hover and pressed:** every pressable answers; quiet wash weaker than selected; no layout shift; disabled shows neither.
- **States:** focus ring visible and unclipped; selected / open / disabled / loading distinct; icon buttons square with tooltips.
- **Keyboard and accessibility (blocking):** the main task completes by keyboard (Tab order, arrows in groups, Enter, Escape returns focus); status never by color alone; contrast holds in both themes.
- **Content states:** empty, loading, error and long content designed.
- **Motion:** inventory written; tokens only; `reduce_motion` honored.
- **Tests:** `#[gpui::test]` covers the controls by shared ID constants.

## 11. Known debt (audit 2026-12-26 baseline)

**Rule:** fix debt in files and widgets you touch; never add new debt.

Recent cleanups (`2026-11-16` through `2026-12-26`, UX audit Batches 1–6B + UI debt Track C): centralized `src/helpers/motion.rs` and `src/helpers/user_error.rs`, eliminated raw `rgb`/`hsla` literals from `src/views/`, removed `ZedisHintBanner` in favor of `Alert` (`29` sites), adopted `Empty` across panel & editor empty/disconnected states (`33` sites) with actionable CTAs, migrated all `Spinner` sizing to `Sizable` (`0` `with_size(px(...))` remaining), enabled `EditorState::active_line_only_when_focused(true)` (`14` sites) and JSON/code `Fold All`/`Unfold All`, added `Button::aria_expanded` (`13` sites), added `LiveRegion` announcements in `ZedisStatusBar` (`2` sites), installed `focus_trap` on modal overlays (`multi_search.rs`, `command_palette.rs`, `recent_keys_palette.rs`, `shortcuts_overlay.rs`), aligned `ZedisDialog` + `ZedisForm` platform button ordering, scaled `ZedisCard` / Markdown headings / shell chrome / form inputs / dense multi-column views (`persistence.rs`, `geo_map.rs` sidebar/inputs, `slowlog_editor/{top_commands,latency}.rs`, `stream_editor/info_pending.rs`, `memory_analysis/render.rs`, `clients_manager.rs`, `metrics/command_stats.rs`, `search_manager/render.rs`, `topology/*`) with `rems` / flex proportions, upgraded all remaining non-virtualized custom clickable controls and standalone `ListItem` nav rows (`account.rs`, `account/signups.rs`, `setting_editor.rs`, `vector_set_editor.rs`, `monitor/summary.rs`, `key_timeline_dialog.rs`, `key_tag_dialog.rs`) to `focus_button` with Tab/Enter/Space + accessibility labels, stabilized dynamic-list `ElementId`s to domain/entity keys, and brought all 8 locales onto unified terminology.

### Compliant invariants (verified 2026-12-26)
- **Zero raw color literals** (`rgb`/`rgba`/`hsla`/hex) in `src/views/**`, `src/components/**`, `crates/zedis-ui/src/**`, `src/root*`, `src/dialogs*`.
- **Zero violations** for: `.cursor_pointer()` (`0`), `ZedisHintBanner` (`0`), `Spinner::new().with_size(px(...))` (`0`), `Button::loading(true)` missing `.icon(...)` (`0`), layout-shifting hover rules (`0`), manual `impl IntoElement` on `Element` (`0`), `window.blur` (`0`), `InputState` `\n` placeholders (`0`), inline `Input` in `ZedisDialog` (`0`), `overflow_y_scrollbar()` + `max_h` on the same element (`0`), `.font_bold()` (`0`, `FontWeight::BOLD` pairs with `get_mono_font_family()`), `Label` inheriting parent `.text_color()` (`0`), bare `div()` wrapping `uniform_list` directly (`0`), hand-rolled `with_animation` (`0`), non-virtualized standalone `ListItem` buttons (`0`), and raw `BaseButton` outside `focus_button` / `sidebar_focus_button` (`0`).
- **Accessibility & `gpui-kit 1.2.0` adoption**: WCAG AA contrast unit tests cover `color.rs` helpers (`2` test functions), `focus_button` / `sidebar_focus_button` (`22` production call sites: `17` `focus_button` + `5` `sidebar_focus_button`) / `focus_trap` (`overlay_handoff.rs` across `4` overlays) / `LiveRegion` (`2` live status regions in `status_bar.rs`) / `Editor` folding (`bytes_editor/bars.rs`) are active, `TimeField` / `Diff` / `DescriptionList` / `SelectableText` are adopted, and `#[gpui::test]` coverage verifies Tab/Enter/Space navigation and `rem_size` scaling across touched views.

### Open debt baseline (2026-12-26)
1. **Remaining `px(...)` layout & sizing (`352` production occurrences / `1,090` total including `738` test assertions across `src/views/`, `src/components/`, `crates/zedis-ui/src/`, `src/root*`, `src/dialogs*`)**:
   - *Resolved dense multi-column & dialog targets*: `persistence.rs`, `geo_map.rs` (search bar & coordinate list sizing), `slowlog_editor/{top_commands,latency}.rs`, `stream_editor/{info_pending,dialogs}.rs`, `memory_analysis/render.rs`, `clients_manager.rs` (cluster breakdown; dialog widths audited), `metrics/{command_stats,alerts_dialog}.rs`, `compare_window.rs` (toolbar inputs), `timeseries_editor.rs` (dialogs & sample table min-height), and `array_editor/dialogs.rs` now use `rems(...)` and flex columns.
   - *Audited & remaining*: most of the `352` production `px(...)` sites are audited 1px hairlines, `uniform_list` / `DataTable` row & cell heights, dialog/pane/window split bounds, chart/sparkline plot heights (`CHART_HEIGHT` / `CHART_LABEL_OVERHANG` in `timeseries_editor.rs`), `bitmap_editor.rs` pixel grid cells, and `geo_map.rs` canvas projection/scale/ruler/tooltip geometry. Remaining dense controls (`array_editor/table.rs`) may move to `rems(...)` as touched.
2. **Component polish & optional kit migrations**:
   - *Overlay/inline controls*: `src/components/kv_delegate.rs` hover copy button vs `Clipboard`, `sidebar.rs` & `root/tabs.rs` small status/risk dots vs `Badge::dot()`, `ZedisStatChip` (`crates/zedis-ui/src/stat_chip.rs`) delegating chip framing to `Tag`.
   - *Custom clickable rows/headers*: **resolved** for all non-virtualized controls (`metrics/command_stats.rs`, `keyspace_notifications/table.rs`, `search_manager/render.rs`, `topology/{cluster_load,cluster_nodes,cluster_slots}.rs`, `title_bar.rs`, `account.rs`, `account/signups.rs`, `setting_editor.rs`, `vector_set_editor.rs`, `monitor/summary.rs`, `key_timeline_dialog.rs`, `key_tag_dialog.rs` all use `focus_button` with Tab focus, Enter/Space activation, and `.accessibility_label`). Intentionally preserved virtualized/popup rows: `uniform_list` / `ListDelegate` items (`bytes_editor/hex_dump.rs`, `json_tree.rs`, `key_tree/delegate.rs`) and arrow-key palette/picker rows (`multi_search.rs`, `recent_keys_palette.rs`, `value_search.rs`, `key_tree/db_select.rs`, `command_palette.rs`).
   - *Multiple `.primary()` calls (`34` production occurrences)*: multi-tab or multi-mode views where mutually exclusive or conditional branches contain `.primary()` buttons (`key_export.rs`, `compare_window.rs`, `keyspace_notifications.rs`, `search_manager/{render,cursor}.rs`, `migration_window/sections.rs`, `function_editor.rs`, `lua_script_library/render.rs`) — audit per active visible mode so only one primary CTA appears simultaneously.
   - *Index-keyed `Button::new` (`4` intentionally indexed sites)*: fixed/value-repeating sets (`term-reply-format` enum, `hash-sample-copy`, `vector-set-sample`, `reco-set-ttl-nx`) stay indexed because sample values or prefixes are not guaranteed unique.
3. **Keyboard scopes & typography**:
   - `7` `.key_context(...)` declarations across `src/views/`, `src/root*`, `src/dialogs*` (`Workspace`, `ConfigEdit`, `ValueDiff`, `KeyTree`, `ValueEditor`, `KvTable`, `JsonPathBar`).
   - Font-weight advisory: `.font_semibold()` / `.font_medium()` sites mostly inherit system UI font without an explicit font family.
