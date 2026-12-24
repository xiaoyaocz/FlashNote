use super::*;
use std::io::Write;
use tempfile::NamedTempFile;
use zip::{ZipWriter, write::SimpleFileOptions};

fn package(parts: &[(&str, &[u8])]) -> NamedTempFile {
    let mut file = NamedTempFile::new().unwrap();
    let mut z = ZipWriter::new(&mut file);
    for &(name, bytes) in parts {
        z.start_file(name, SimpleFileOptions::default()).unwrap();
        z.write_all(bytes).unwrap();
    }
    z.finish().unwrap();
    file
}

fn ole(parts: &[(&str, &[u8])]) -> NamedTempFile {
    let mut file = NamedTempFile::new().unwrap();
    let mut f = cfb::CompoundFile::create(&mut file).unwrap();
    for &(name, bytes) in parts {
        f.create_stream(name).unwrap().write_all(bytes).unwrap();
    }
    f.flush().unwrap();
    drop(f);
    file
}

fn open(file: &NamedTempFile) -> Vec<Page> {
    let before = std::fs::read(file.path()).unwrap();
    let pages = read(file.path(), &AtomicBool::new(false)).unwrap();
    assert_eq!(before, std::fs::read(file.path()).unwrap());
    pages
}
fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn docx_reads_runs_entities_tables_and_embedded_images_only() {
    let doc = r#"<w:document><w:body>
    <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>A&amp;B &#x2022; </w:t></w:r><w:r><w:t>正文</w:t></w:r></w:p>
    <w:p><w:r><w:instrText>not a value</w:instrText><w:t>cached</w:t></w:r></w:p>
    <w:tbl><w:tr><w:tc><w:p><w:r><w:t>一</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>2</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
    <w:p><a:blip r:embed="rId1"/><a:blip r:embed="rId2"/><a:blip r:embed="rId3"/></w:p>
    </w:body></w:document>"#;
    let rel = br#"<Relationships>
      <Relationship Id="rId1" Target="media/a.png"/>
      <Relationship Id="rId2" TargetMode="External" Target="media/b.png"/>
      <Relationship Id="rId3" Target="../../word/media/a.png"/>
    </Relationships>"#;
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(10, 6)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let f = package(&[
        ("word/document.xml", doc.as_bytes()),
        ("word/_rels/document.xml.rels", rel),
        ("word/media/a.png", png.get_ref()),
        ("word/media/b.png", png.get_ref()),
        ("word/vbaProject.bin", b"unused"),
    ]);
    let pages = open(&f);
    assert_eq!(pages.len(), 1);
    let [
        Block::Heading(title),
        Block::Text(value),
        Block::Row(row),
        Block::Image(bytes),
    ] = &pages[0].blocks[..]
    else {
        panic!("unexpected blocks")
    };
    assert_eq!(title, "A&B • 正文");
    assert_eq!(value, "cached");
    assert_eq!(row, &["一", "2"]);
    assert_eq!(bytes, png.get_ref());
}

#[test]
fn pptx_follows_slide_order_not_lexical_filenames() {
    let f = package(&[
        ("ppt/presentation.xml", br#"<p:presentation><p:sldIdLst><p:sldId r:id="s2"/><p:sldId r:id="s1"/></p:sldIdLst></p:presentation>"#),
        ("ppt/_rels/presentation.xml.rels", br#"<Relationships><Relationship Id="s1" Target="/ppt/slides/slide1.xml"/><Relationship Id="s2" Target="slides/slide2.xml"/></Relationships>"#),
        ("ppt/slides/slide1.xml", b"<p:sld><a:p><a:r><a:t>B</a:t></a:r></a:p></p:sld>"),
        ("ppt/slides/slide2.xml", br#"<p:sld><p:sp><p:ph type="title"/><a:p><a:r><a:t>A</a:t></a:r></a:p></p:sp></p:sld>"#),
    ]);
    let pages = open(&f);
    assert_eq!(pages.len(), 2);
    assert!(matches!(&pages[0].blocks[0], Block::Heading(s) if s == "A"));
    assert!(matches!(&pages[1].blocks[0], Block::Text(s) if s == "B"));
}

#[test]
fn xlsx_resolves_shared_text_styles_cached_formulas_and_sparse_coordinates() {
    let sheet=br#"<worksheet><dimension ref="A1:XFD1048576"/><sheetData>
        <row r="2"><c r="A2" t="s"><v>0</v></c><c r="C2"><f>1+2</f><v>3</v></c><c r="D2" s="1"><v>43831</v></c></row>
        <row r="1048576"><c r="XFD1048576" t="inlineStr"><is><t>End</t></is></c></row>
        </sheetData></worksheet>"#;
    let f = package(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="采购" r:id="rId1"/></sheets></workbook>"#.as_bytes(),
        ),
        ("xl/worksheets/sheet1.xml", sheet),
        (
            "xl/sharedStrings.xml",
            "<sst><si><r><t>项</t></r><r><t>目</t></r></si></sst>".as_bytes(),
        ),
        (
            "xl/styles.xml",
            br#"<styleSheet><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></styleSheet>"#,
        ),
    ]);
    let pages = open(&f);
    assert_eq!(pages.len(), 2);
    assert!(pages[0].title.starts_with("采购"));
    assert!(matches!(&pages[0].blocks[1],Block::Row(c) if c == &["2","项目","","3","2020-01-01"]));
    assert!(
        matches!(&pages[1].blocks[0],Block::Row(c) if c.last().unwrap()=="XFD" && c.len()<=COLUMNS)
    );
    assert!(
        matches!(&pages[1].blocks[1],Block::Row(c) if c[0]=="1048576" && c.last().unwrap()=="End")
    );
}

#[test]
fn legacy_doc_reads_only_the_active_mixed_encoding_piece_table() {
    let mut body = vec![0u8; 512];
    body[..2].copy_from_slice(&0xa5ecu16.to_le_bytes());
    body[76] = 4;
    body[0x1a6] = 33;
    body.extend_from_slice(b"Hi");
    body.extend(wide("中文"));
    body.extend(wide("Inactive data"));
    let mut clx = vec![2, 28, 0, 0, 0];
    for v in [0u32, 2, 4] {
        clx.extend(v.to_le_bytes());
    }
    for fc in [0x4000_0400u32, 514] {
        clx.extend([0, 0]);
        clx.extend(fc.to_le_bytes());
        clx.extend([0, 0]);
    }
    let f = ole(&[("WordDocument", &body), ("0Table", &clx)]);
    let pages = open(&f);
    assert!(matches!(&pages[0].blocks[0],Block::Text(v) if v=="Hi中文"));
}

#[test]
fn legacy_xls_reads_biff_strings_and_numbers_without_dimension_allocation() {
    fn rec(kind: u16, bytes: &[u8]) -> Vec<u8> {
        [
            kind.to_le_bytes().as_slice(),
            &(bytes.len() as u16).to_le_bytes(),
            bytes,
        ]
        .concat()
    }
    let mut stream = rec(0x85, &[0, 0, 0, 0, 0, 0, 1, 0, b'A']);
    stream.extend(rec(0xfc, &[1, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, b'X']));
    stream.extend(rec(0x3c, &[1, b'Y', 0]));
    stream.extend(rec(10, &[]));
    let pos = stream.len() as u32;
    stream[4..8].copy_from_slice(&pos.to_le_bytes());
    stream.extend(rec(0x200, &[255; 14]));
    stream.extend(rec(0xfd, &[0; 10]));
    stream.extend(rec(0x27e, &[0, 0, 1, 0, 0, 0, 170, 0, 0, 0]));
    stream.extend(rec(10, &[]));
    let pages = open(&ole(&[("Workbook", &stream)]));
    assert!(matches!(&pages[0].blocks[1],Block::Row(v) if v==&["1","XY","42"]));
}

#[test]
fn legacy_ppt_uses_outline_text_records() {
    fn atom(kind: u16, data: &[u8]) -> Vec<u8> {
        [
            &[0u8, 0][..],
            &kind.to_le_bytes(),
            &(data.len() as u32).to_le_bytes(),
            data,
        ]
        .concat()
    }
    let mut stream = atom(1011, &[0; 20]);
    stream.extend(atom(3999, &[0; 4]));
    stream.extend(atom(4000, &wide("幻灯片")));
    stream.extend(atom(3999, &[1, 0, 0, 0]));
    stream.extend(atom(4008, b"Body"));
    let pages = open(&ole(&[(
        "PowerPoint Document",
        &atom(1000, &atom(4080, &stream)),
    )]));
    assert!(matches!(&pages[0].blocks[0],Block::Heading(s) if s=="幻灯片"));
    assert!(matches!(&pages[0].blocks[1],Block::Text(s) if s=="Body"));
}

#[test]
fn rejects_dtd_corruption_and_cancellation_and_limits_layout_work() {
    let cancelled = AtomicBool::new(true);
    let valid = AtomicBool::new(false);
    for bad in ["<a><b></a>", "<!DOCTYPE a><a/>", "<a>&private;</a>"] {
        let f = package(&[("word/document.xml", bad.as_bytes())]);
        assert!(read(f.path(), &valid).is_err());
    }
    let paragraphs = "<w:p><w:t>Text</w:t></w:p>".repeat(127);
    let f = package(&[("word/document.xml", paragraphs.as_bytes())]);
    assert!(read(f.path(), &cancelled).is_err());
    let pages = open(&f);
    assert!(pages.iter().all(|p| p.blocks.len() <= ROWS));
    assert_eq!(pages.iter().map(|p| p.blocks.len()).sum::<usize>(), 127);
}
