use super::{
    check_line_bounds, MenuBuilder, ParsedFavoritesSource, MAX_FOREIGN_SOURCE_BYTES,
    MAX_SOURCE_LINE_BYTES,
};
use quick_xml::{
    events::{BytesStart, Event},
    Decoder, Reader, XmlVersion,
};
use quickthorn_api::{
    FavoritesImportBound, FavoritesImportSource, FavoritesImportSyntaxProblem,
    FavoritesInterchangeError,
};

/// Read navigation records directly beneath DirectoryHotList; refuse declared/external entities.
pub fn parse_double_commander(
    bytes: &[u8],
) -> Result<ParsedFavoritesSource, FavoritesInterchangeError> {
    if bytes.len() as u64 > MAX_FOREIGN_SOURCE_BYTES {
        return Err(limit(
            FavoritesImportBound::SourceBytes,
            MAX_FOREIGN_SOURCE_BYTES,
        ));
    }
    check_line_bounds(bytes)?;
    std::str::from_utf8(bytes).map_err(|_| encoding_error())?;
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().check_comments = true;
    reader.config_mut().check_end_names = true;
    let mut builder = MenuBuilder::new(FavoritesImportSource::DoubleCommander);
    let mut depth = 0usize;
    let mut roots = 0usize;
    let mut hotlist_depth = None;
    let mut position = 0usize;
    let mut version = XmlVersion::Implicit1_0;
    loop {
        match reader
            .read_event()
            .map_err(|_| syntax(FavoritesImportSyntaxProblem::InvalidDocument))?
        {
            Event::DocType(_) => {
                return Err(syntax(FavoritesImportSyntaxProblem::DoctypeForbidden))
            }
            Event::Decl(decl) => {
                if roots != 0 {
                    return Err(syntax(FavoritesImportSyntaxProblem::InvalidDocument));
                }
                let declared = decl
                    .version()
                    .map_err(|_| syntax(FavoritesImportSyntaxProblem::InvalidDocument))?;
                let declared: &[u8] = declared.as_ref();
                version = match declared {
                    b"1.0" => XmlVersion::Explicit1_0,
                    b"1.1" => XmlVersion::Explicit1_1,
                    _ => return Err(syntax(FavoritesImportSyntaxProblem::UnsupportedVersion)),
                };
                if let Some(encoding) = decl.encoding() {
                    let encoding = encoding
                        .map_err(|_| syntax(FavoritesImportSyntaxProblem::InvalidAttribute))?;
                    if !encoding.eq_ignore_ascii_case(b"utf-8") {
                        return Err(encoding_error());
                    }
                }
            }
            Event::Start(start) => {
                if depth == 0 {
                    roots += 1;
                }
                depth += 1;
                check_depth(depth)?;
                let attrs = attributes(&start, reader.decoder(), version)?;
                if start.name().as_ref() == b"DirectoryHotList" && hotlist_depth.is_none() {
                    hotlist_depth = Some(depth);
                } else if start.name().as_ref() == b"HotDir"
                    && hotlist_depth == depth.checked_sub(1)
                {
                    push_hotdir(&mut builder, &mut position, attrs)?;
                }
            }
            Event::Empty(start) => {
                if depth == 0 {
                    roots += 1;
                }
                check_depth(depth + 1)?;
                let attrs = attributes(&start, reader.decoder(), version)?;
                if start.name().as_ref() == b"HotDir" && hotlist_depth == Some(depth) {
                    push_hotdir(&mut builder, &mut position, attrs)?;
                }
            }
            Event::End(_) => {
                if depth == 0 {
                    return Err(syntax(FavoritesImportSyntaxProblem::UnbalancedXml));
                }
                if hotlist_depth == Some(depth) {
                    hotlist_depth = None;
                }
                depth -= 1;
            }
            Event::GeneralRef(reference) => {
                let name: &[u8] = reference.as_ref();
                if reference
                    .resolve_char_ref()
                    .map_err(|_| syntax(FavoritesImportSyntaxProblem::InvalidDocument))?
                    .is_none()
                    && !matches!(name, b"amp" | b"lt" | b"gt" | b"apos" | b"quot")
                {
                    return Err(syntax(FavoritesImportSyntaxProblem::InvalidDocument));
                }
            }
            Event::Text(text) if depth == 0 && !text.iter().all(u8::is_ascii_whitespace) => {
                return Err(syntax(FavoritesImportSyntaxProblem::InvalidDocument));
            }
            Event::CData(_) if depth == 0 => {
                return Err(syntax(FavoritesImportSyntaxProblem::InvalidDocument))
            }
            Event::Eof => {
                if depth != 0 {
                    return Err(syntax(FavoritesImportSyntaxProblem::UnbalancedXml));
                }
                if roots != 1 {
                    return Err(syntax(FavoritesImportSyntaxProblem::InvalidDocument));
                }
                return Ok(builder.finish());
            }
            _ => {}
        }
        if roots > 1 {
            return Err(syntax(FavoritesImportSyntaxProblem::InvalidDocument));
        }
    }
}

#[derive(Default)]
struct HotDir {
    name: Option<String>,
    path: Option<String>,
    target: Option<String>,
    sort_ignored: bool,
}
fn attributes(
    start: &BytesStart<'_>,
    decoder: Decoder,
    version: XmlVersion,
) -> Result<HotDir, FavoritesInterchangeError> {
    let mut values = HotDir::default();
    for attribute in start.attributes().with_checks(true) {
        let attribute =
            attribute.map_err(|_| syntax(FavoritesImportSyntaxProblem::InvalidAttribute))?;
        if attribute.value.len() > MAX_SOURCE_LINE_BYTES {
            return Err(limit(
                FavoritesImportBound::AttributeBytes,
                MAX_SOURCE_LINE_BYTES as u64,
            ));
        }
        match attribute.key.as_ref() {
            b"Name" | b"Path" | b"Target" => {
                let value = attribute
                    .decoded_and_normalized_value(version, decoder)
                    .map_err(|_| syntax(FavoritesImportSyntaxProblem::InvalidAttribute))?
                    .into_owned();
                match attribute.key.as_ref() {
                    b"Name" => values.name = Some(value),
                    b"Path" => values.path = Some(value),
                    _ => values.target = Some(value),
                }
            }
            b"PathSort" | b"TargetSort" => values.sort_ignored = true,
            _ => {}
        }
    }
    Ok(values)
}
fn push_hotdir(
    builder: &mut MenuBuilder,
    position: &mut usize,
    values: HotDir,
) -> Result<(), FavoritesInterchangeError> {
    *position += 1;
    if let (Some(name), Some(path)) = (values.name, values.path) {
        builder.push(
            format!("hotdir{position}"),
            Ok(name),
            Ok(path),
            values.target.map(Ok),
            false,
            values.sort_ignored,
        )?;
    }
    Ok(())
}
fn check_depth(depth: usize) -> Result<(), FavoritesInterchangeError> {
    if depth > 32 {
        Err(limit(FavoritesImportBound::XmlDepth, 32))
    } else {
        Ok(())
    }
}
fn limit(bound: FavoritesImportBound, limit: u64) -> FavoritesInterchangeError {
    FavoritesInterchangeError::LimitExceeded { bound, limit }
}
fn syntax(problem: FavoritesImportSyntaxProblem) -> FavoritesInterchangeError {
    FavoritesInterchangeError::Syntax {
        source: FavoritesImportSource::DoubleCommander,
        problem,
    }
}
fn encoding_error() -> FavoritesInterchangeError {
    FavoritesInterchangeError::Encoding {
        encoding: "utf-8".into(),
    }
}
