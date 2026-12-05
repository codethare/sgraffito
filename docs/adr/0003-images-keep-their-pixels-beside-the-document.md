# Images keep their pixels beside the document

An **Image** is a **Shape**, and a `Doc` is cloned whole for every undo step (64 of them live at once), so
the pixels cannot live inside the document: a 4 MB picture would be copied by every stroke drawn after it.
The document stores a hash; `assets/<sha256>.png` beside the boards stores the bytes, one file per distinct
picture, written once at import and never rewritten.

**Considered Options**

- Base64 inside the board JSON. One file stays the whole picture on disk, but the undo history copies the
  bytes on every step, every debounced save rewrites them, and the board file grows from kilobytes to
  megabytes.
- A path to the user's own file. No copy, but moving, renaming or deleting the source silently empties the
  drawing, the board changes when a file outside it changes, and a board cannot leave the machine it was
  drawn on.

**Consequences**: copying `Board 1.json` somewhere else does not carry its pictures, and packing assets
into one archive is a separate export decision. Assets are swept at startup — a picture deleted during a
session stays on disk until then, because the undo history may still need it.
