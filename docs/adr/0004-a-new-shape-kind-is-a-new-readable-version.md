# A new shape kind is a new readable version

`ShapeKind` is a serde enum, and the board decoder runs the version gate before serde. An older build that
meets an `image` shape therefore fails inside `serde` ("unknown variant"), which sends the board down the
same recovery path as a corrupt file: the file is renamed to `.bak` and an empty board takes its place.
Adding `ShapeKind::Image` raises `VERSION` and `READABLE_VERSION` to 9, so the older build refuses the file
at the version gate with a message that names the problem.

**Considered Options**

- Keep version 8. The old build still loses the board, only with a worse error.
- Encode an image as a `Rect` with a `file` field instead of a new kind. The old build opens the board, draws
  a rectangle, and rewrites the file without the picture — a silent downgrade is worse than a refusal,
  because it destroys the drawing while looking like success.

**Consequences**: AGENTS.md's "new fields must be optional" rule gains a companion: a new field is
compatible, a new element kind is not, and the difference is the version number.
