//! Strict, bounded, streaming PDF content-stream parser.
//! 严格、有界、流式的 PDF 内容流解析器。
//!
//! Replaces `lopdf::content::Content::decode` on every engine path for two
//! safety properties:
//! 1. **O(1) memory & hard budgets**: streams operations through a callback
//!    instead of materializing `Vec<Operation>`, and bounds total operations,
//!    total parsed objects, pending operands, and container nesting depth so a
//!    tiny compressed stream with millions of `q Q` pairs cannot amplify into
//!    hundreds of MiB of heap allocations.
//! 2. **Strict ISO 32000-1 parsing (fail-closed)**: recognizes all six PDF
//!    whitespace bytes (including `\x00` NUL and `\x0C` FF, which lopdf's
//!    `content_space` misses and silently truncates at), rejects unparsed
//!    trailing tokens or malformed syntax instead of returning a partial prefix,
//!    and fails closed on inline images (`BI ... ID ... EI`) whose binary
//!    boundaries cannot be trusted without a full image decoder.

use std::ops::ControlFlow;

use lopdf::{Document, Object, ObjectId};

/// Maximum operations processed per content stream before failing closed.
/// Real vector-heavy pages rarely exceed tens of thousands of operations;
/// capping here bounds CPU time on hostile inputs while streaming keeps RAM O(1).
pub(crate) const MAX_CONTENT_OPERATIONS: usize = 250_000;

/// Maximum total parsed objects (scalars, names, strings, containers, and
/// nested elements) per content stream. Bounds CPU and nested-array work.
pub(crate) const MAX_CONTENT_OBJECTS: usize = 1_000_000;

/// Maximum operands buffered before an operator appears. Bounds peak heap
/// usage against operand-flood streams (`1 1 1 1 ...` with no operator).
pub(crate) const MAX_PENDING_OPERANDS: usize = 65_536;

/// Maximum container nesting depth (`[` / `<<`).
const MAX_NESTING_DEPTH: usize = 64;

/// Compact operand representation carrying only the payloads engine consumers
/// inspect (`Name`, `String`, `Array` of strings for `TJ`); numbers, booleans,
/// nulls, and dictionaries are strictly validated and represented as `Other`
/// without heap allocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContentOperand {
    Name(Vec<u8>),
    String(Vec<u8>),
    Array(Vec<ContentOperand>),
    Other,
}

impl ContentOperand {
    pub(crate) fn as_name(&self) -> Option<&[u8]> {
        match self {
            Self::Name(bytes) => Some(bytes.as_slice()),
            _ => None,
        }
    }
}

/// Failure modes of strict content-stream parsing. All callers that mutate
/// resources or fonts must treat every error variant as fail-closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContentParseError {
    Syntax,
    BudgetExceeded,
    UnsupportedInlineImage,
}

/// Strictly collect and decompress a page's `/Contents` stream(s) within
/// `limit` bytes.
///
/// Unlike `lopdf::Document::get_page_content_with_limit`, this never falls back
/// to raw still-compressed bytes when a stream's filter fails to decompress,
/// and never ignores missing/malformed `/Contents` entries. A page without
/// `/Contents` (or with `/Contents null`) returns `Some(Vec::new())`.
pub(crate) fn page_content_bytes_strict(
    document: &Document,
    page_id: ObjectId,
    limit: usize,
) -> Option<Vec<u8>> {
    let Object::Dictionary(page_dict) = document.objects.get(&page_id)? else {
        return None;
    };
    let entry = match page_dict.get(b"Contents") {
        Ok(Object::Null) | Err(_) => return Some(Vec::new()),
        Ok(entry) => entry,
    };

    let mut out = Vec::new();
    match entry {
        Object::Reference(id) => match document.objects.get(id)? {
            Object::Stream(stream) => {
                let bytes = stream.get_plain_content_with_limit(limit).ok()?;
                return Some(bytes);
            }
            Object::Array(items) => {
                append_content_stream_array(document, items, limit, &mut out)?;
            }
            Object::Null => return Some(Vec::new()),
            _ => return None,
        },
        Object::Array(items) => {
            append_content_stream_array(document, items, limit, &mut out)?;
        }
        _ => return None,
    }
    Some(out)
}

fn append_content_stream_array(
    document: &Document,
    items: &[Object],
    limit: usize,
    out: &mut Vec<u8>,
) -> Option<()> {
    for item in items {
        let Object::Reference(stream_id) = item else {
            return None;
        };
        let Object::Stream(stream) = document.objects.get(stream_id)? else {
            return None;
        };
        let remaining = limit.saturating_sub(out.len());
        let bytes = stream.get_plain_content_with_limit(remaining).ok()?;
        if out.len().saturating_add(bytes.len()) > limit {
            return None;
        }
        out.extend_from_slice(&bytes);
        if out.len() < limit {
            out.push(b'\n');
        }
    }
    Some(())
}

/// Stream every `(operator, operands)` in `data` through `visitor`, enforcing
/// strict PDF content-stream syntax and hard operation/object/operand budgets.
///
/// Returning `ControlFlow::Break(val)` stops parsing immediately and returns
/// `Ok(Some(val))`; exhausting the full stream cleanly returns `Ok(None)`.
pub(crate) fn visit_content_operations<B, F>(
    data: &[u8],
    mut visitor: F,
) -> Result<Option<B>, ContentParseError>
where
    F: FnMut(&[u8], &[ContentOperand]) -> ControlFlow<B>,
{
    let mut parser = ContentParser::new(data);
    let mut operands: Vec<ContentOperand> = Vec::new();
    let mut operations: usize = 0;

    loop {
        parser.skip_ws_and_comments();
        let Some(&byte) = parser.peek() else {
            if !operands.is_empty() {
                return Err(ContentParseError::Syntax);
            }
            return Ok(None);
        };

        match byte {
            b'(' => {
                let s = parser.parse_literal_string()?;
                parser.count_object()?;
                push_operand(&mut operands, ContentOperand::String(s))?;
            }
            b'<' => {
                if parser.peek_at(1) == Some(b'<') {
                    parser.skip_dictionary(0)?;
                    parser.count_object()?;
                    push_operand(&mut operands, ContentOperand::Other)?;
                } else {
                    let s = parser.parse_hex_string()?;
                    parser.count_object()?;
                    push_operand(&mut operands, ContentOperand::String(s))?;
                }
            }
            b'[' => {
                let items = parser.parse_array(0)?;
                parser.count_object()?;
                push_operand(&mut operands, ContentOperand::Array(items))?;
            }
            b'/' => {
                let name = parser.parse_name()?;
                parser.count_object()?;
                push_operand(&mut operands, ContentOperand::Name(name))?;
            }
            b')' | b'>' | b']' | b'{' | b'}' => {
                return Err(ContentParseError::Syntax);
            }
            _ => {
                let token = parser.read_regular_token();
                if token.is_empty() {
                    return Err(ContentParseError::Syntax);
                }
                if is_pdf_number(token) || matches!(token, b"true" | b"false" | b"null") {
                    parser.count_object()?;
                    push_operand(&mut operands, ContentOperand::Other)?;
                } else if token == b"BI" {
                    // Inline image binary payloads can contain arbitrary bytes
                    // (including "EI" inside compressed streams); fail closed
                    // rather than guessing where the image ends.
                    return Err(ContentParseError::UnsupportedInlineImage);
                } else {
                    operations += 1;
                    if operations > MAX_CONTENT_OPERATIONS {
                        return Err(ContentParseError::BudgetExceeded);
                    }
                    if let ControlFlow::Break(value) = visitor(token, &operands) {
                        return Ok(Some(value));
                    }
                    operands.clear();
                }
            }
        }
    }
}

#[inline]
fn push_operand(
    operands: &mut Vec<ContentOperand>,
    operand: ContentOperand,
) -> Result<(), ContentParseError> {
    if operands.len() >= MAX_PENDING_OPERANDS {
        return Err(ContentParseError::BudgetExceeded);
    }
    operands.push(operand);
    Ok(())
}

/// ISO 32000-1 Table 1: NUL, HT, LF, FF, CR, SP.
#[inline]
fn is_pdf_whitespace(byte: u8) -> bool {
    matches!(byte, 0x00 | 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

/// ISO 32000-1 Table 2: `( ) < > [ ] { } / %`.
#[inline]
fn is_pdf_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

/// ISO 32000-1 §7.3.3 numeric objects: `[+-]? (digits+ ('.' digits*)? | '.' digits+)`.
fn is_pdf_number(token: &[u8]) -> bool {
    let bytes = match token.first() {
        Some(b'+' | b'-') => &token[1..],
        _ => token,
    };
    if bytes.is_empty() {
        return false;
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    for &b in bytes {
        if b.is_ascii_digit() {
            seen_digit = true;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
        } else {
            return false;
        }
    }
    seen_digit
}

#[inline]
fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

struct ContentParser<'a> {
    data: &'a [u8],
    pos: usize,
    objects: usize,
}

impl<'a> ContentParser<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            objects: 0,
        }
    }

    #[inline]
    fn peek(&self) -> Option<&u8> {
        self.data.get(self.pos)
    }

    #[inline]
    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.data.get(self.pos + offset).copied()
    }

    #[inline]
    fn next_byte(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(byte)
    }

    #[inline]
    fn count_object(&mut self) -> Result<(), ContentParseError> {
        self.objects += 1;
        if self.objects > MAX_CONTENT_OBJECTS {
            return Err(ContentParseError::BudgetExceeded);
        }
        Ok(())
    }

    fn skip_ws_and_comments(&mut self) {
        while let Some(&byte) = self.peek() {
            if is_pdf_whitespace(byte) {
                self.pos += 1;
            } else if byte == b'%' {
                self.pos += 1;
                while let Some(&c) = self.peek() {
                    self.pos += 1;
                    if c == b'\n' || c == b'\r' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn read_regular_token(&mut self) -> &'a [u8] {
        let start = self.pos;
        while let Some(&byte) = self.peek() {
            if is_pdf_whitespace(byte) || is_pdf_delimiter(byte) {
                break;
            }
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    fn parse_name(&mut self) -> Result<Vec<u8>, ContentParseError> {
        // Consume leading '/'.
        if self.next_byte() != Some(b'/') {
            return Err(ContentParseError::Syntax);
        }
        let mut out = Vec::new();
        while let Some(&byte) = self.peek() {
            if is_pdf_whitespace(byte) || is_pdf_delimiter(byte) {
                break;
            }
            self.pos += 1;
            if byte == b'#' {
                let hi = self
                    .next_byte()
                    .and_then(hex_nibble)
                    .ok_or(ContentParseError::Syntax)?;
                let lo = self
                    .next_byte()
                    .and_then(hex_nibble)
                    .ok_or(ContentParseError::Syntax)?;
                out.push((hi << 4) | lo);
            } else {
                out.push(byte);
            }
        }
        Ok(out)
    }

    fn parse_literal_string(&mut self) -> Result<Vec<u8>, ContentParseError> {
        if self.next_byte() != Some(b'(') {
            return Err(ContentParseError::Syntax);
        }
        let mut out = Vec::new();
        let mut paren_depth: usize = 1;
        while let Some(byte) = self.next_byte() {
            match byte {
                b'(' => {
                    paren_depth += 1;
                    out.push(b'(');
                }
                b')' => {
                    paren_depth -= 1;
                    if paren_depth == 0 {
                        return Ok(out);
                    }
                    out.push(b')');
                }
                b'\\' => {
                    let Some(escaped) = self.next_byte() else {
                        return Err(ContentParseError::Syntax);
                    };
                    match escaped {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0C),
                        b'(' => out.push(b'('),
                        b')' => out.push(b')'),
                        b'\\' => out.push(b'\\'),
                        b'\r' => {
                            if self.peek() == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut val = u16::from(escaped - b'0');
                            for _ in 0..2 {
                                if let Some(&next) = self.peek() {
                                    if (b'0'..=b'7').contains(&next) {
                                        self.pos += 1;
                                        val = (val << 3) | u16::from(next - b'0');
                                    } else {
                                        break;
                                    }
                                }
                            }
                            out.push((val & 0xFF) as u8);
                        }
                        other => out.push(other),
                    }
                }
                b'\r' => {
                    // ISO 32000-1 §7.3.4.2: unescaped CR or CRLF becomes LF.
                    if self.peek() == Some(&b'\n') {
                        self.pos += 1;
                    }
                    out.push(b'\n');
                }
                other => out.push(other),
            }
        }
        Err(ContentParseError::Syntax)
    }

    fn parse_hex_string(&mut self) -> Result<Vec<u8>, ContentParseError> {
        if self.next_byte() != Some(b'<') {
            return Err(ContentParseError::Syntax);
        }
        let mut out = Vec::new();
        let mut pending_hi: Option<u8> = None;
        while let Some(byte) = self.next_byte() {
            if byte == b'>' {
                if let Some(hi) = pending_hi {
                    out.push(hi << 4);
                }
                return Ok(out);
            }
            if is_pdf_whitespace(byte) {
                continue;
            }
            let nibble = hex_nibble(byte).ok_or(ContentParseError::Syntax)?;
            match pending_hi {
                Some(hi) => {
                    out.push((hi << 4) | nibble);
                    pending_hi = None;
                }
                None => pending_hi = Some(nibble),
            }
        }
        Err(ContentParseError::Syntax)
    }

    fn parse_array(&mut self, depth: usize) -> Result<Vec<ContentOperand>, ContentParseError> {
        if depth >= MAX_NESTING_DEPTH {
            return Err(ContentParseError::BudgetExceeded);
        }
        if self.next_byte() != Some(b'[') {
            return Err(ContentParseError::Syntax);
        }
        // Only String and nested Array elements are retained inside arrays
        // (TJ only inspects strings); numbers/names/dicts are still strictly
        // parsed and counted against MAX_CONTENT_OBJECTS without allocating.
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            let Some(&byte) = self.peek() else {
                return Err(ContentParseError::Syntax);
            };
            if byte == b']' {
                self.pos += 1;
                return Ok(items);
            }
            let elem = self.parse_nested_value(depth + 1)?;
            if matches!(elem, ContentOperand::String(_) | ContentOperand::Array(_)) {
                items.push(elem);
            }
        }
    }

    fn skip_dictionary(&mut self, depth: usize) -> Result<(), ContentParseError> {
        if depth >= MAX_NESTING_DEPTH {
            return Err(ContentParseError::BudgetExceeded);
        }
        if self.next_byte() != Some(b'<') || self.next_byte() != Some(b'<') {
            return Err(ContentParseError::Syntax);
        }
        loop {
            self.skip_ws_and_comments();
            let Some(&byte) = self.peek() else {
                return Err(ContentParseError::Syntax);
            };
            if byte == b'>' {
                if self.peek_at(1) == Some(b'>') {
                    self.pos += 2;
                    return Ok(());
                }
                return Err(ContentParseError::Syntax);
            }
            // Dictionary keys must be PDF names.
            if byte != b'/' {
                return Err(ContentParseError::Syntax);
            }
            let _ = self.parse_name()?;
            self.count_object()?;
            self.skip_ws_and_comments();
            let _ = self.parse_nested_value(depth + 1)?;
        }
    }

    fn parse_nested_value(&mut self, depth: usize) -> Result<ContentOperand, ContentParseError> {
        let Some(&byte) = self.peek() else {
            return Err(ContentParseError::Syntax);
        };
        self.count_object()?;
        match byte {
            b'(' => self.parse_literal_string().map(ContentOperand::String),
            b'<' => {
                if self.peek_at(1) == Some(b'<') {
                    self.skip_dictionary(depth)?;
                    Ok(ContentOperand::Other)
                } else {
                    self.parse_hex_string().map(ContentOperand::String)
                }
            }
            b'[' => self.parse_array(depth).map(ContentOperand::Array),
            b'/' => {
                let _ = self.parse_name()?;
                Ok(ContentOperand::Other)
            }
            b')' | b'>' | b']' | b'{' | b'}' => Err(ContentParseError::Syntax),
            _ => {
                let token = self.read_regular_token();
                if is_pdf_number(token) || matches!(token, b"true" | b"false" | b"null") {
                    Ok(ContentOperand::Other)
                } else {
                    Err(ContentParseError::Syntax)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_all_pdf_whitespace_including_form_feed_and_nul() {
        let stream =
            b"BT /F1 24 Tf 30 120 Td (BEFORE) Tj ET\n\x0cBT /F2 24 Tf 30 60 Td (AFTER) Tj ET\x00";
        let mut fonts = Vec::new();
        let res = visit_content_operations(stream, |op, operands| {
            if op == b"Tf" {
                if let Some(name) = operands.first().and_then(ContentOperand::as_name) {
                    fonts.push(name.to_vec());
                }
            }
            ControlFlow::<()>::Continue(())
        });
        assert_eq!(res, Ok(None));
        assert_eq!(fonts, vec![b"F1".to_vec(), b"F2".to_vec()]);
    }

    #[test]
    fn rejects_unterminated_and_trailing_tokens_strictly() {
        assert_eq!(
            visit_content_operations(b"BT /F1 12 Tf (unterminated", |_, _| {
                ControlFlow::<()>::Continue(())
            }),
            Err(ContentParseError::Syntax)
        );
        assert_eq!(
            visit_content_operations(b"BT /F1 12", |_, _| ControlFlow::<()>::Continue(())),
            Err(ContentParseError::Syntax)
        );
        assert_eq!(
            visit_content_operations(b"q ] Q", |_, _| ControlFlow::<()>::Continue(())),
            Err(ContentParseError::Syntax)
        );
    }

    #[test]
    fn fails_closed_on_inline_images() {
        let stream = b"q BI /W 1 /H 1 /CS /G /BPC 8 ID \x00 EI Q";
        assert_eq!(
            visit_content_operations(stream, |_, _| ControlFlow::<()>::Continue(())),
            Err(ContentParseError::UnsupportedInlineImage)
        );
    }

    #[test]
    fn enforces_operation_and_pending_operand_budgets() {
        let mut ops_bomb = Vec::with_capacity((MAX_CONTENT_OPERATIONS + 10) * 2);
        for _ in 0..=MAX_CONTENT_OPERATIONS {
            ops_bomb.extend_from_slice(b"q\n");
        }
        assert_eq!(
            visit_content_operations(&ops_bomb, |_, _| ControlFlow::<()>::Continue(())),
            Err(ContentParseError::BudgetExceeded)
        );

        let mut operand_bomb = Vec::with_capacity((MAX_PENDING_OPERANDS + 10) * 2);
        for _ in 0..=MAX_PENDING_OPERANDS {
            operand_bomb.extend_from_slice(b"1 ");
        }
        operand_bomb.extend_from_slice(b"cm");
        assert_eq!(
            visit_content_operations(&operand_bomb, |_, _| ControlFlow::<()>::Continue(())),
            Err(ContentParseError::BudgetExceeded)
        );
    }

    #[test]
    fn decodes_literal_hex_and_escaped_name_operands() {
        let stream = b"/F#31 12 Tf [(Hi\\040\\(ok\\)) -50 <0016 0022>] TJ";
        let mut seen_name = Vec::new();
        let mut seen_strings = Vec::new();
        let res = visit_content_operations(stream, |op, operands| {
            match op {
                b"Tf" => {
                    seen_name = operands[0].as_name().unwrap().to_vec();
                }
                b"TJ" => {
                    if let Some(ContentOperand::Array(items)) = operands.first() {
                        for item in items {
                            if let ContentOperand::String(bytes) = item {
                                seen_strings.push(bytes.clone());
                            }
                        }
                    }
                }
                _ => {}
            }
            ControlFlow::<()>::Continue(())
        });
        assert_eq!(res, Ok(None));
        assert_eq!(seen_name, b"F1");
        assert_eq!(
            seen_strings,
            vec![b"Hi (ok)".to_vec(), vec![0x00, 0x16, 0x00, 0x22]]
        );
    }
}
