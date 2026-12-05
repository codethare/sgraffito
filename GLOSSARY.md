# sgraffito

A drawing surface on the Wayland wallpaper layer: one document, a board per named drawing, and a rail of
tools beside it.

## Language

**Board**:
One named drawing surface — `Board 1`, `ideas` — holding the elements drawn on it. The **Doc** holds the
boards and names the active one.

**Shape**:
An element placed by two corners and turned by an angle: a rectangle or circle, a line or arrow, or an
**Image**. A shape carries the only stable element id, so a line's attachment can name one and follow it
when it moves.
_Avoid_: element, item, object

**Image**:
A **Shape** that paints the pixels of one **Asset** inside its box rather than a stroke or a fill. Its box
resizes in proportion by default and `Shift` frees the ratio.
_Avoid_: picture, bitmap, photo element

**Asset**:
The pixels of one picture, named by a hash of its bytes, so a board can hold an **Image** without holding
the pixels and two **Images** of the same picture agree on one name.
_Avoid_: file, blob, texture, image data
