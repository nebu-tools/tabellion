// Table styles shared by Typst documents and the Word reports R writes.
#import "@local/tabellion:0.1.0": table-style, styled-table

#let compact = table-style(
  name: "Compact Data", font-size: 9pt,
  header: (fill: rgb("#7f6000"), color: white, bold: true),
  band-fill: rgb("#fff2cc"),
  top: 1.5pt + rgb("#7f6000"), bottom: 1.5pt + rgb("#7f6000"),
  numbers: "decimal",
)

#let field-green = table-style(
  name: "Field Green",
  header: (fill: rgb("#385723"), color: white, bold: true),
  band-fill: rgb("#e2efda"),
  top: 1pt + rgb("#385723"), bottom: 1pt + rgb("#385723"),
  inside-h: 0.25pt + rgb("#a9d08e"),
)
