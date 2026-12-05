//! A Typst dictionary as a table style.
//!
//! The keys are those of `table-style` in the `tabellion` package; a
//! dictionary written by hand with the same keys works the same. Lengths
//! become points, colours six hexadecimal digits, strokes borders.

use nebu_docx::content::{
    Border, Color, LineStyle, NumberAlign, Padding, RowLook, TableBorders, TableStyleDef,
};
use typst_library::foundations::{Dict, FromValue, Repr, Resolve, StyleChain, Value};
use typst_library::layout::Length;
use typst_library::visualize::{Paint, Stroke};

use crate::map::hex_color;

const KEYS: [&str; 15] = [
    "name",
    "font",
    "font-size",
    "padding",
    "header",
    "band-fill",
    "first-column",
    "top",
    "bottom",
    "left",
    "right",
    "inside-h",
    "inside-v",
    "numbers",
    "tabellion-table-style",
];

/// A table style from a Typst value.
pub(crate) fn from_value(value: &Value, styles: StyleChain) -> Result<TableStyleDef, String> {
    let Value::Dict(dict) = value else {
        return Err(format!("a table style is a dictionary, not {}", value.ty()));
    };
    for (key, _) in dict.iter() {
        if !KEYS.contains(&key.as_str()) || key.as_str() == "tabellion-table-style" {
            return Err(format!(
                "a table style has no key {key:?}; the keys are {}",
                KEYS[..14].join(", ")
            ));
        }
    }
    let name = match get(dict, "name") {
        Some(Value::Str(s)) if !s.as_str().trim().is_empty() => s.to_string(),
        _ => return Err("a table style needs a name".into()),
    };
    Ok(TableStyleDef {
        name,
        font: match get(dict, "font") {
            None => None,
            Some(Value::Str(s)) => Some(s.to_string()),
            Some(v) => return Err(format!("font is a font name, not {}", v.ty())),
        },
        size: match get(dict, "font-size") {
            None => None,
            Some(v) => Some(length(v, styles, "font-size")?),
        },
        borders: TableBorders {
            top: border(dict, "top", styles)?,
            bottom: border(dict, "bottom", styles)?,
            left: border(dict, "left", styles)?,
            right: border(dict, "right", styles)?,
            inside_h: border(dict, "inside-h", styles)?,
            inside_v: border(dict, "inside-v", styles)?,
        },
        padding: match get(dict, "padding") {
            None => None,
            Some(Value::Dict(d)) => {
                let side = |k: &str| -> Result<f64, String> {
                    match get(d, k) {
                        None => Ok(0.0),
                        Some(v) => length(v, styles, &format!("padding.{k}")),
                    }
                };
                Some(Padding {
                    top: side("top")?,
                    right: side("right")?,
                    bottom: side("bottom")?,
                    left: side("left")?,
                })
            }
            Some(v) => {
                let all = length(v, styles, "padding")?;
                Some(Padding {
                    top: all,
                    right: all,
                    bottom: all,
                    left: all,
                })
            }
        },
        header: look(dict, "header", styles)?,
        band_fill: match get(dict, "band-fill") {
            None => None,
            Some(v) => Some(color(v, "band-fill")?),
        },
        first_column: look(dict, "first-column", styles)?,
        numbers: match get(dict, "numbers") {
            None => None,
            Some(Value::Str(s)) if s.as_str() == "right" => Some(NumberAlign::Right),
            Some(Value::Str(s)) if s.as_str() == "decimal" => Some(NumberAlign::Decimal),
            Some(v) => {
                return Err(format!(
                    "numbers is \"right\" or \"decimal\", not {}",
                    v.repr()
                ));
            }
        },
    })
}

/// A key's value; `none` counts as absent.
fn get<'d>(dict: &'d Dict, key: &str) -> Option<&'d Value> {
    match dict.get(key) {
        Ok(Value::None) | Err(_) => None,
        Ok(v) => Some(v),
    }
}

fn length(v: &Value, styles: StyleChain, key: &str) -> Result<f64, String> {
    let l =
        Length::from_value(v.clone()).map_err(|_| format!("{key} is a length, not {}", v.ty()))?;
    Ok(l.resolve(styles).to_pt())
}

fn color(v: &Value, key: &str) -> Result<Color, String> {
    match v {
        Value::Color(c) => Ok(hex_color(c)),
        _ => Err(format!(
            "{key} is a colour such as rgb(\"#385723\"), not {}",
            v.ty()
        )),
    }
}

fn border(dict: &Dict, key: &str, styles: StyleChain) -> Result<Option<Border>, String> {
    let Some(v) = get(dict, key) else {
        return Ok(None);
    };
    stroke(v, styles, key).map(Some)
}

/// A stroke, a length or a colour as a border.
fn stroke(v: &Value, styles: StyleChain, key: &str) -> Result<Border, String> {
    let s = Stroke::<Length>::from_value(v.clone()).map_err(|_| {
        format!(
            "{key} is a stroke such as 1pt + rgb(\"#385723\"), not {}",
            v.ty()
        )
    })?;
    let width = match s.thickness {
        typst_library::foundations::Smart::Custom(l) => l.resolve(styles).to_pt(),
        typst_library::foundations::Smart::Auto => 1.0,
    };
    if !(0.25..=6.0).contains(&width) {
        return Err(format!(
            "{key} is {width} pt wide; Word draws lines 0.25 to 6 pt wide"
        ));
    }
    let color = match s.paint {
        typst_library::foundations::Smart::Custom(Paint::Solid(c)) => hex_color(&c),
        typst_library::foundations::Smart::Custom(_) => {
            return Err(format!("{key} needs a solid colour"));
        }
        typst_library::foundations::Smart::Auto => Color::new("000000").expect("a colour"),
    };
    let style = match s.dash {
        typst_library::foundations::Smart::Custom(Some(_)) => LineStyle::Dashed,
        _ => LineStyle::Single,
    };
    Ok(Border {
        width,
        color,
        style,
    })
}

fn look(dict: &Dict, key: &str, styles: StyleChain) -> Result<Option<RowLook>, String> {
    let Some(v) = get(dict, key) else {
        return Ok(None);
    };
    let Value::Dict(d) = v else {
        return Err(format!(
            "{key} is a dictionary of fill, color, bold and border"
        ));
    };
    for (k, _) in d.iter() {
        if !["fill", "color", "bold", "border"].contains(&k.as_str()) {
            return Err(format!(
                "{key} has no key {k:?}; its keys are fill, color, bold and border"
            ));
        }
    }
    Ok(Some(RowLook {
        fill: match get(d, "fill") {
            None => None,
            Some(v) => Some(color(v, &format!("{key}.fill"))?),
        },
        color: match get(d, "color") {
            None => None,
            Some(v) => Some(color(v, &format!("{key}.color"))?),
        },
        bold: match get(d, "bold") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(v) => return Err(format!("{key}.bold is true or false, not {}", v.ty())),
        },
        border: match get(d, "border") {
            None => None,
            Some(v) => Some(stroke(v, styles, &format!("{key}.border"))?),
        },
    }))
}
