# Inserted images arrive by paste and the control socket, not by drag and drop

The obvious gestures are to drag a PNG from a file manager onto the wallpaper and to click an image block
on the rail. Neither is in the first cut. The daemon has no drag and drop at all — its only `wl_data_device`
path is a read-only selection fetch of `text/plain` — and whether a drop lands on a `wlr-layer-shell`
surface depends on the compositor's `keyboard_interactivity` handling, so the gesture costs a new input
subsystem before it can carry a byte. A rail block would need a file chooser, which a layer surface cannot
present without a toolkit dialog. The first cut takes `Ctrl+V` with `image/png`, and with `text/uri-list`
when no image bytes are offered — copying a file in a file manager is exactly that — plus
`sgraffito image <path>` for scripts and for the headless end-to-end check.

**Consequences**: the clipboard path covers the intention behind drag and drop, so the subsystem waits for
a separate decision that names what it adds. A board copied to another machine without its asset directory
loses its pictures; packing assets into a single archive is the export question, and it is not answered
here.
