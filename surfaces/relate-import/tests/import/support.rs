//! Shared fixtures: files, options, queries, Parquet and HTTP helpers.

use std::fs;
use std::path::Path;

use relate::{Database, Value};
use relate_import::{parse_group, OnError, Options};

pub fn write(dir: &Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    p.to_string_lossy().into_owned()
}

pub fn opts(db: &Path, nodes: &[String], rels: &[String]) -> Options {
    Options {
        database: db.to_string_lossy().into_owned(),
        nodes: nodes.iter().map(|n| parse_group(n).unwrap()).collect(),
        relationships: rels.iter().map(|n| parse_group(n).unwrap()).collect(),
        on_error: OnError::Fail,
        check: false,
        progress: false,
        null: None,
        graph_type: false,
    }
}

/// The first column of the first row of `q`.
pub fn scalar(db: &Database, q: &str) -> Value {
    let mut c = db.connect().unwrap();
    c.query(q).unwrap().rows[0][0].clone()
}

pub fn count(db: &Database, q: &str) -> i64 {
    match scalar(db, q) {
        Value::Int(i) => i,
        _ => panic!("the first column of `{q}` is not an int"),
    }
}

pub fn text(db: &Database, q: &str) -> String {
    match scalar(db, q) {
        Value::String(s) => s.to_string(),
        _ => panic!("the first column of `{q}` is not a string"),
    }
}

pub fn write_parquet(path: &Path, columns: Vec<(&str, arrow_array::ArrayRef)>) {
    write_parquet_with(path, columns, parquet::basic::Compression::UNCOMPRESSED);
}

pub fn write_parquet_with(
    path: &Path,
    columns: Vec<(&str, arrow_array::ArrayRef)>,
    compression: parquet::basic::Compression,
) {
    let batch = arrow_array::RecordBatch::try_from_iter(columns).unwrap();
    let file = fs::File::create(path).unwrap();
    let props = parquet::file::properties::WriterProperties::builder()
        .set_compression(compression)
        .build();
    let mut w = parquet::arrow::ArrowWriter::try_new(file, batch.schema(), Some(props)).unwrap();
    w.write(&batch).unwrap();
    w.close().unwrap();
}

pub fn parquet_fixture(dir: &Path) -> (String, String) {
    parquet_fixture_with(dir, parquet::basic::Compression::UNCOMPRESSED)
}

/// The same fixture, its two files compressed with `compression`.
pub fn parquet_fixture_with(
    dir: &Path,
    compression: parquet::basic::Compression,
) -> (String, String) {
    use arrow_array::{ArrayRef, Int64Array, StringArray};
    use std::sync::Arc;
    let people = dir.join("people.parquet");
    write_parquet_with(
        &people,
        vec![
            (
                "id:ID(Person)",
                Arc::new(Int64Array::from(vec![1, 2, 3])) as ArrayRef,
            ),
            (
                "name",
                Arc::new(StringArray::from(vec!["ada", "bob", "cy"])) as ArrayRef,
            ),
            (
                "age:int",
                Arc::new(Int64Array::from(vec![36, 41, 29])) as ArrayRef,
            ),
        ],
        compression,
    );
    let knows = dir.join("knows.parquet");
    write_parquet_with(
        &knows,
        vec![
            (
                ":START_ID(Person)",
                Arc::new(Int64Array::from(vec![1, 2])) as ArrayRef,
            ),
            (
                ":END_ID(Person)",
                Arc::new(Int64Array::from(vec![2, 3])) as ArrayRef,
            ),
        ],
        compression,
    );
    (
        people.to_string_lossy().into_owned(),
        knows.to_string_lossy().into_owned(),
    )
}

/// Plain Parquet columns (no header syntax) and a mapping that names, types
/// and selects them.
pub fn plain_parquet(dir: &Path) -> (String, String) {
    use arrow_array::{ArrayRef, Int64Array, StringArray};
    use std::sync::Arc;
    let tags = dir.join("tags.parquet");
    write_parquet(
        &tags,
        vec![
            (
                "Id",
                Arc::new(Int64Array::from(vec![10, 20, 30])) as ArrayRef,
            ),
            (
                "TagName",
                Arc::new(StringArray::from(vec!["rust", "go", "zig"])) as ArrayRef,
            ),
            (
                "Count",
                Arc::new(Int64Array::from(vec![5, 4, 3])) as ArrayRef,
            ),
            (
                "Unused",
                Arc::new(Int64Array::from(vec![0, 0, 0])) as ArrayRef,
            ),
        ],
    );
    let links = dir.join("links.parquet");
    write_parquet(
        &links,
        vec![
            ("src", Arc::new(Int64Array::from(vec![10, 20])) as ArrayRef),
            ("dst", Arc::new(Int64Array::from(vec![20, 30])) as ArrayRef),
            (
                "since",
                Arc::new(Int64Array::from(vec![2001, 2002])) as ArrayRef,
            ),
        ],
    );
    (
        tags.to_string_lossy().into_owned(),
        links.to_string_lossy().into_owned(),
    )
}

/// Serve `body` once per connection on a loopback port; returns the base URL.
pub fn serve(files: Vec<(String, Vec<u8>)>) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let mut buf = [0u8; 2048];
            // a client that went away mid-request is not this server's failure
            let Ok(n) = s.read(&mut buf) else { continue };
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
            let hit = files.iter().find(|(p, _)| *p == path);
            let (status, body) = match hit {
                Some((_, b)) => ("200 OK", b.clone()),
                None => ("404 Not Found", Vec::new()),
            };
            let sent = write!(
                s,
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            )
            .and_then(|()| s.write_all(&body));
            if sent.is_err() {
                continue;
            }
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// The store at `path`, opened.
pub fn open_store(path: &Path) -> Database {
    Database::open(path.to_str().unwrap()).unwrap()
}

/// Whether `query` is refused.
pub fn refused(db: &Database, query: &str) -> bool {
    db.connect().unwrap().query(query).is_err()
}
