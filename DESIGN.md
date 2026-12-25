# Discodex main window design

How the main window (`src/dashboard/`) looks and behaves. The top bar (`src/dashboard/hud/`) has its own, quieter look.

## Principles

1. **Calm first.** People open this window beside their work. Color means an agent, a state, or something you can act on. Everything else is gray.
2. **Real data only.** Every pet, window light, and block stands for something recorded. Missing data says so and is never filled in.
3. **Plain words.** Headings say what is true right now ("2 agents working"), not what the section is called.
4. **One idea per page.** Live is an office, Usage is a skyline, Projects is a city, and Discord is a set of wires you can cut.

## Color

| Role | Value | Name in `ui.rs` |
| --- | --- | --- |
| Background | `#121214` | `BG` |
| Raised, raised on hover, selected | `#1B1B1F`, `#25252A`, `#2E2E35` | `RAISED`, `RAISED_HOVER`, `SELECTED` |
| Lines | white at 7% | `LINE` |
| Text: main, second, third | `#F3F3F4`, `#ABABB3`, `#8D8D96` | `INK`, `INK2`, `INK3` |
| An agent needs you | `#9DBBFF`, `#7AA2FF` | `NEED`, `NEED_STRONG` |
| Done, warning, blocked | `#3EE08F`, `#E9A23B`, `#F0716B` | `RUN`, `WARN`, `BLOCKED` |

The theme color appears only on switches, tab underlines, highlights, and the user's pet.

Agents take their color from `AGENT_HUES` in `model.rs`. The order is fixed and based on all-time use, so an agent keeps its color when the period changes. With more than eight agents, the rest share gray. Text never uses an agent color: a swatch or logo beside it shows who it belongs to.

## Type and space

- `Segoe UI Variable`, 13.5 px for text and 12.5 px for notes. Icons come from `Segoe Fluent Icons`.
- The main total on Usage is drawn in blocks by `pixels.rs`.
- Sections are separated by space and a thin line, not by cards.
- Pages are one column in the popup and put sections side by side when there is room.
- Use `one_line()` for text that may not fit. GPUI's `truncate()` can cut text off without the "…".

## Charts

- One block is a fixed amount, printed under the chart. Amounts under half a block become a thin sliver, never a full block.
- Every chart answers the pointer with exact numbers.
- Overlapping translucent paths must not share a paint layer, because GPUI blends them twice.

## Motion

- Things move only when **Animate this window** is on, Windows animations are on, and the window is in use.
- Pets advance every 125 ms. Discord redraws every 33 ms for the dots on the wires. Nothing redraws when nothing moves.

## States

- **Loading:** the page says it is reading usage. Totals never show `$0.00` in the meantime.
- **Nothing yet:** says what will appear and how to get it.
- **No price:** shows "No price" and names the models next to the total.
- **Errors:** say what went wrong and what to do, and keep the last good numbers.
- **Clearing saved history** asks first.

## Keyboard

Everything works with `Tab` and `Enter`. The focus ring shows only during keyboard use. `Esc` leaves a text field, then cancels a question, then closes the popup. It never closes the full window. All keys are in [docs/USAGE.md](docs/USAGE.md).
