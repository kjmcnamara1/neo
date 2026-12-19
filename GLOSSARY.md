# neo

A modal terminal editor organized around a persistent background session server with thin terminal clients.

## Language

### Workspace hierarchy

**Session**:
A single background server process that owns all editor state, including spaces, windows, panes, buffers, registers, and undo history.
_Avoid_: Server state, instance

**Space**:
A project workspace rooted at a directory (the nearest Git repository root or working directory), grouping its own open buffers and windows.
_Avoid_: Project, workspace, tab group

**Window**:
One terminal client view attached to a space, owning its layout, active mode, pending input, and transient overlays.
_Avoid_: Client, frame, terminal

**Layout**:
The tree of tiled panes and floating panels arranged within a window's usable area.
_Avoid_: Split tree, window grid

**Pane**:
A single viewing slot inside a layout that displays one buffer with its own selections, scroll position, and closed folds.
_Avoid_: Split, view, editor tab

**Buffer**:
An in-memory text document (file-backed, scratch, or special-purpose such as explorer, item list, multibuffer, or terminal) shared across panes.
_Avoid_: Document, file, text model

### Pane projection

**Viewport**:
The screen-space projection of one pane: its chrome, visible display rows, pinned sticky headers, scroll position, and bidirectional mapping between screen coordinates and buffer positions.
_Avoid_: View metrics, display config, pane geometry

**Chrome**:
The non-text bands reserved around a pane's text area — winbar, per-pane statusline, sign column, line-number or tree gutter, filter box, and scrollbar.
_Avoid_: Margin, decoration, frame border

**Display Row**:
A single horizontal row inside a pane's text area: a wrapped segment of a buffer line, a collapsed fold summary, or a virtual line attached below a buffer line.
_Avoid_: Visual line, screen line, soft line

**Sticky Header**:
An enclosing fold-start line pinned to the top of a pane's text area after its actual buffer line has scrolled out of view.
_Avoid_: Context header, pinned line

**Scroll Region**:
An unoccluded screen rectangle within a tiled pane that a client terminal may shift natively during vertical scrolling.
_Avoid_: Blit rect, scroll band
