// Table styles that Typst and the Word documents tabellion writes share.
//
// `table-style` makes a style: a dictionary that tabellion writes into
// Word as a real table style. `styled-table` draws a table in that look
// when Typst compiles to PDF, and marks it for tabellion, which then
// gives the Word table the style and leaves the look to it.
//
// Import it with `#import "@local/tabellion:0.1.0": table-style, styled-table`.
// tabellion has the package built in; for Typst itself, copy this
// directory into the local package directory as tabellion/0.1.0.

#let _keys = (
  "name", "font", "font-size", "padding", "header", "band-fill",
  "first-column", "top", "bottom", "left", "right", "inside-h",
  "inside-v", "numbers",
)

// A table style. Every argument but the name may be left out.
//
// - name: the name Word shows in its table design gallery.
// - font, font-size: the font and size of the table's text.
// - padding: the space between a cell's border and its text, a length or
//   a dictionary of top, right, bottom and left.
// - header, first-column: dictionaries of fill, color, bold and border
//   (a stroke below the header rows, right of the first column).
// - band-fill: the fill of every other body row, from the first.
// - top, bottom, left, right, inside-h, inside-v: the table's borders as
//   strokes, such as `1pt + rgb("#385723")`.
// - numbers: "right" or "decimal", how columns of numbers align.
#let table-style(
  name: none, font: none, font-size: none, padding: none, header: none,
  band-fill: none, first-column: none, top: none, bottom: none,
  left: none, right: none, inside-h: none, inside-v: none,
  numbers: "right",
) = {
  assert(type(name) == str, message: "a table style needs a name")
  assert(numbers in ("right", "decimal"),
    message: "numbers is \"right\" or \"decimal\"")
  (
    name: name, font: font, font-size: font-size, padding: padding,
    header: header, band-fill: band-fill, first-column: first-column,
    top: top, bottom: bottom, left: left, right: right,
    inside-h: inside-h, inside-v: inside-v, numbers: numbers,
  )
}

#let _get(d, key) = if d == none { none } else { d.at(key, default: none) }

// A table in a table style. The arguments after the style are those of
// `table`; the first row is taken as the header row.
#let styled-table(style, ..args) = {
  for key in style.keys() {
    assert(key in _keys, message: "a table style has no key " + repr(key))
  }
  let header = _get(style, "header")
  let first = _get(style, "first-column")
  let fill = (x, y) => {
    if y == 0 and _get(header, "fill") != none { header.fill }
    else if x == 0 and _get(first, "fill") != none { first.fill }
    else if y > 0 and calc.odd(y) and _get(style, "band-fill") != none { style.band-fill }
    else { none }
  }
  let stroke = (x, y) => (
    left: if x == 0 { _get(style, "left") } else { _get(style, "inside-v") },
    right: _get(style, "right"),
    top: if y == 0 { _get(style, "top") } else if y == 1 and _get(header, "border") != none { header.border } else { _get(style, "inside-h") },
    bottom: none,
  )
  [#metadata((tabellion-table-style: style))<tabellion-table-style>]
  {
    set text(font: style.font) if _get(style, "font") != none
    set text(size: style.font-size) if _get(style, "font-size") != none
    show table.cell.where(y: 0): set text(
      fill: if _get(header, "color") != none { header.color } else { black },
      weight: if _get(header, "bold") == true { "bold" } else { "regular" },
    )
    table(
      fill: fill,
      stroke: stroke,
      ..args.pos(),
      table.hline(stroke: _get(style, "bottom")),
      ..args.named(),
    )
  }
}

// Keep a block from the source Word document byte-for-byte by its stable id
// (such as "p:1A2B3C4D", "t:3F2A11C0", or "#5").
#let keep(id) = {
  assert(type(id) == str, message: "keep needs a block id string")
  [#metadata((tabellion-keep: id))<tabellion-keep>]
}
