use std::sync::Arc;

use alpha2_model::{ProviderSource, Rgba};

use super::hostile::{pdf_document, pdf_object_stream, pdf_of_object_streams, pdf_stream};
use crate::{ExtensionError, NoResources, Registry};

const RECTANGLE: &str = "0 0 60 30 re f";

const HELD: &str = "the dictionaries the PDF's pages name take more than";
const READ: &str = "bytes for its pages";
const LISTED: &str = "page trees list more than";

fn opened(file: Vec<u8>) -> Result<usize, ExtensionError> {
    let first = ProviderSource::Pdf {
        page: 1,
        background: Rgba::new(1.0, 1.0, 1.0, 1.0),
    };
    let source =
        Registry::with_defaults().open(&first, Some(file.into()), Arc::new(NoResources))?;
    Ok(source.report().items.len())
}

fn refused_saying(file: Vec<u8>, says: &str) {
    match opened(file) {
        Err(ExtensionError::Budget(reason)) if reason.contains(says) => {}
        other => panic!("expected `too large: ...{says}...`, got {other:?}"),
    }
}

fn joined(count: usize, text: impl FnMut(usize) -> String) -> String {
    (0..count).map(text).collect()
}

fn find(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("the bytes are in the file")
}

fn names(count: usize) -> String {
    joined(count, |index| format!("/N{index} 4 0 R "))
}

fn references(first: usize, count: usize) -> String {
    joined(count, |index| format!("{} 0 R ", first + index))
}

fn pages(count: usize, node: &str, shared: &str, more: &str, page: &str) -> Vec<u8> {
    let mut objects = vec![
        format!("<< /Type /Pages {node} /Kids [{}] >>", references(6, count)).into_bytes(),
        shared.as_bytes().to_vec(),
        pdf_stream("", RECTANGLE.as_bytes()),
        more.as_bytes().to_vec(),
    ];
    objects.extend(std::iter::repeat_n(page.as_bytes().to_vec(), count));
    pdf_document(&objects)
}

#[test]
fn resources_the_pages_share_count_for_every_page() {
    const PAGE: &str = "<< /Type /Page /Resources 3 0 R /Contents 4 0 R >>";
    let nested = |count: usize, fonts: usize| {
        let shared = "<< /XObject 5 0 R /Font << /F1 4 0 R >> >>";
        pages(count, "", shared, &format!("<< {} >>", names(fonts)), PAGE)
    };
    assert_eq!(
        opened(nested(2000, 3000)).expect("ordinary resources"),
        2000
    );
    refused_saying(nested(2000, 20_000), HELD);

    let shared = format!("<< /ProcSet [/PDF] {} >>", names(20_000));
    refused_saying(pages(2000, "", &shared, "null", PAGE), HELD);

    let many = format!("<< /Font << {} >> >>", names(5000));
    refused_saying(pages(9000, "", &many, "null", PAGE), HELD);
}

#[test]
fn resources_the_pages_inherit_count_for_every_page() {
    const PAGE: &str = "<< /Type /Page /Contents 4 0 R >>";
    let node = |count: usize| format!("/Resources << /Pattern << {} >> >>", names(count));
    assert_eq!(
        opened(pages(2000, &node(200), "null", "null", PAGE)).expect("ordinary resources"),
        2000
    );
    refused_saying(pages(2000, &node(20_000), "null", "null", PAGE), HELD);

    let names = format!("<< {} >>", names(20_000));
    let node = "/Resources << /Shading 3 0 R >>";
    refused_saying(pages(2000, node, &names, "null", PAGE), HELD);

    let own = "<< /Type /Page /Resources << /Font << >> >> /Contents 4 0 R >>";
    assert_eq!(
        opened(pages(2000, node, &names, "null", own)).expect("resources of their own"),
        2000
    );
}

#[test]
fn resources_behind_a_reference_no_table_lists_are_inherited() {
    let mut file = pages(
        2000,
        "/Resources << /Font 3 0 R >>",
        &format!("<< {} >>", names(20_000)),
        "null",
        "<< /Type /Page /Resources 9999 0 R /Contents 4 0 R >>",
    );
    file.extend_from_slice(b"\n9999 0 obj\n<< >>\nendobj\n");
    refused_saying(file, HELD);
}

#[test]
fn resources_in_an_object_stream_count_for_every_page() {
    let resources = format!("<< /Properties << {} >> >>", names(20_000));
    let root = format!("<< /Type /Pages /Kids [{}] >>", references(20, 2000));
    let mut members: Vec<(u32, &[u8])> = vec![
        (10, b"<< /Type /Catalog /Pages 11 0 R >>"),
        (11, root.as_bytes()),
        (12, resources.as_bytes()),
    ];
    members.extend((20..2020).map(|number| (number, &b"<< /Type /Page /Resources 12 0 R >>"[..])));
    let held: Vec<_> = (0_u16..)
        .zip(&members)
        .map(|(index, (number, _))| (*number, 1, index))
        .collect();
    refused_saying(
        pdf_of_object_streams(&[pdf_object_stream(&members)], &held),
        HELD,
    );
}

#[test]
fn pages_found_without_a_page_tree_count_their_resources() {
    let names = format!("<< {} >>", names(20_000));
    let page = "<< /Resources << /Font 3 0 R >> /Contents 4 0 R >>";
    let mut objects = vec![
        b"<< /Type /Pages >>".to_vec(),
        names.into_bytes(),
        pdf_stream("", RECTANGLE.as_bytes()),
    ];
    objects.extend(std::iter::repeat_n(page.as_bytes().to_vec(), 2000));
    refused_saying(pdf_document(&objects), HELD);
}

#[test]
fn pages_listed_by_many_nodes_count_for_each() {
    let nodes = |count: usize, kids: usize| {
        let kids = format!("[{}]", "<< /Type /Page >> ".repeat(kids));
        pages(count, "", &kids, "null", "<< /Type /Pages /Kids 3 0 R >>")
    };
    assert_eq!(opened(nodes(30, 30)).expect("900 pages"), 900);
    refused_saying(nodes(1000, 1000), LISTED);

    let mut doubling = vec![b"<< /Type /Pages /Kids 3 0 R >>".to_vec()];
    for next in 4..64 {
        let node = format!("<< /Type /Pages /Kids {next} 0 R >> ");
        doubling.push(format!("[{node}{node}]").into_bytes());
    }
    doubling.push(b"[<< /Type /Page >>]".to_vec());
    refused_saying(pdf_document(&doubling), LISTED);
}

#[test]
fn a_long_object_that_every_page_reads_is_refused() {
    let text = format!("({})", "x".repeat(1 << 20));
    for page in [
        "<< /Type /Page /Rotate 3 0 R >>",
        "<< /Type /Page /MediaBox 3 0 R >>",
        "<< /Type /Page /CropBox 3 0 R >>",
        "<< /Type 3 0 R >>",
        "<< /Type /Page /Resources 3 0 R >>",
        "<< /Type /Page /Resources << /Font 3 0 R >> >>",
    ] {
        refused_saying(pages(9000, "", &text, "null", page), READ);
    }
    let kids = format!("[{}]", references(6, 9000));
    refused_saying(
        pages(9000, "", &kids, "null", "<< /Type /Pages /Kids 3 0 R >>"),
        READ,
    );
}

#[test]
fn objects_a_table_lists_by_an_offset_into_their_number_are_counted() {
    let resources = format!("<< /Font << {} >> >>", names(20_000));
    let mut file = pages(
        2000,
        "",
        "null",
        "null",
        "<< /Type /Page /Resources 3 0 R /Contents 4 0 R >>",
    );
    let at = find(&file, b"3 0 obj");
    let row = find(&file, format!("{at:010} 00000 n ").as_bytes());
    let table = find(&file, b"xref\n0 ");
    for (number, first) in [
        ("99999993 0 obj", "0 "),
        ("3.0 0 obj", "0 "),
        ("3 %\n0 obj", "0 "),
        ("99999993 0 obj", "0.0 "),
    ] {
        let mut moved = file.clone();
        let digit = moved.len() + first.len() - 2 + number.find('3').expect("a digit");
        moved.extend_from_slice(format!("{number}\n{resources}\nendobj\n").as_bytes());
        moved[row..row + 10].copy_from_slice(format!("{digit:010}").as_bytes());
        moved.splice(table + 5..table + 7, first.bytes());
        refused_saying(moved, HELD);
    }
    file.extend_from_slice(b"startxref\n0\n%%EOF\n");
    let start = file.len();
    file.extend_from_slice(format!("3.0 0 obj\n{resources}\nendobj\n").as_bytes());
    file[start - 1] = b'\n';
    refused_saying(file, HELD);
}
