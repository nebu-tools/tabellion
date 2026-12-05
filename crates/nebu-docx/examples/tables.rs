//! Times inserting tables one call at a time into a growing document:
//!
//!   cargo run --release -p nebu-docx --example tables -- samples/report-template.docx 500
//!
//! Each call adds a table of 20 rows by 5 columns with a caption at the
//! end; the program prints the time of the first and the last call and of
//! all of them.
use std::time::Instant;

use nebu_docx::content::{Block, Cell, Inline, Row, Table};
use nebu_docx::{Document, Place, WriteOptions};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut doc = Document::open(&args[1]).expect("a document");
    let n: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(500);
    let cell = |t: &str| {
        Cell::new(vec![Block::Paragraph {
            style: None,
            align: None,
            content: vec![Inline::text(t)],
        }])
    };
    let table = Table {
        rows: (0..21)
            .map(|r| Row {
                cells: (0..5).map(|c| cell(&format!("{r}.{c}"))).collect(),
            })
            .collect(),
        header_rows: 1,
        first_column: false,
        style: None,
        widths: None,
        caption: Some(vec![Inline::text("Sites")]),
        label: None,
    };
    let blocks = vec![Block::Table(table)];
    let opts = WriteOptions::default();
    let all = Instant::now();
    let mut last = 0.0;
    for i in 0..n {
        let t = Instant::now();
        doc.insert(Place::End, &blocks, &opts).expect("inserted");
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if i == 0 {
            println!("first call: {ms:.1} ms");
        }
        last = ms;
    }
    println!("last call: {last:.1} ms");
    println!("{n} calls: {:.2} s", all.elapsed().as_secs_f64());
}
