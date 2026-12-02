use crate::LspServerState;
use crate::protocol::{Lifecycle, Output};
use std::borrow::BorrowMut;
use std::io::{self, BufRead, Read, Write};
use std::time::Instant;

/// Read one UTF-8 LSP message. Clean EOF between frames returns `None`.
pub fn read_lsp_message<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    match read_lsp_message_inner(reader) {
        Ok(msg) => Ok(msg),
        Err(err) => {
            let safe_msg = cad_observe::sanitize_message(&err.to_string());
            if matches!(
                err.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
            ) {
                cad_observe::tracing::warn!(
                    component = "cad-lsp.transport",
                    operation = "read_lsp_message",
                    error_type = "LspFramingError",
                    "{safe_msg}"
                );
            } else {
                cad_observe::tracing::error!(
                    component = "cad-lsp.transport",
                    operation = "read_lsp_message",
                    code = cad_observe::codes::R016_IO_ERROR,
                    error_type = "IoError",
                    "{safe_msg}"
                );
            }
            Err(err)
        }
    }
}

fn read_lsp_message_inner<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    const MAX_HEADERS: u64 = 8 * 1024;
    let mut headers = reader.take(MAX_HEADERS);
    let mut line = String::new();
    let mut length = None;
    loop {
        line.clear();
        if headers.read_line(&mut line)? == 0 {
            return if headers.limit() == MAX_HEADERS {
                Ok(None)
            } else if headers.limit() == 0 {
                Err(invalid_data("LSP headers exceed 8 KiB"))
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Incomplete LSP headers",
                ))
            };
        }
        let Some(header) = line.strip_suffix("\r\n") else {
            return Err(invalid_data("LSP header lines must end in CRLF"));
        };
        if header.is_empty() {
            break;
        }
        let (name, value) = header
            .split_once(':')
            .ok_or_else(|| invalid_data("Malformed LSP header"))?;
        if name.eq_ignore_ascii_case("Content-Length") {
            let value = value.trim();
            if length.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid_data("Invalid or duplicate Content-Length"));
            }
            length = Some(
                value
                    .parse::<u64>()
                    .map_err(|_| invalid_data("Invalid Content-Length"))?,
            );
        }
    }
    let length = length.ok_or_else(|| invalid_data("Missing Content-Length"))?;
    let mut body = Vec::new();
    let mut reader = headers.into_inner().take(length);
    reader.read_to_end(&mut body)?;
    if reader.limit() != 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Incomplete LSP message body",
        ));
    }
    String::from_utf8(body)
        .map(Some)
        .map_err(|_| invalid_data("LSP message body must be UTF-8"))
}

/// Write and flush one LSP frame. `Content-Length` counts bytes.
pub fn write_lsp_message<W: Write>(writer: &mut W, message: &str) -> io::Result<()> {
    let res = (|| -> io::Result<()> {
        write!(writer, "Content-Length: {}\r\n\r\n", message.len())?;
        writer.write_all(message.as_bytes())?;
        writer.flush()
    })();
    if let Err(err) = &res {
        cad_observe::tracing::error!(
            component = "cad-lsp.transport",
            operation = "write_lsp_message",
            code = cad_observe::codes::R016_IO_ERROR,
            error_type = "IoError",
            "{}",
            cad_observe::sanitize_message(&err.to_string())
        );
    }
    res
}

/// Serve one LSP session over a buffered input stream and a writable output stream.
/// Returns when the client sends `exit` or closes its input between messages.
pub fn serve_stdio<R: BufRead, W: Write>(
    mut state: impl BorrowMut<LspServerState>,
    mut reader: R,
    mut writer: W,
) -> io::Result<()> {
    let started = Instant::now();
    cad_observe::tracing::info!(
        component = "cad-lsp.transport",
        operation = "serve_stdio",
        "starting stdio LSP session"
    );
    let state = state.borrow_mut();
    let mut lifecycle = Lifecycle::default();
    let res = (|| -> io::Result<()> {
        while let Some(message) = read_lsp_message(&mut reader)? {
            match state.dispatch(&mut lifecycle, &message) {
                Output::Message(response) => {
                    write_lsp_message(&mut writer, &response.to_string())?;
                }
                Output::Messages(responses) => {
                    for response in responses {
                        write_lsp_message(&mut writer, &response.to_string())?;
                    }
                }
                Output::Silent => {}
                Output::Exit => break,
            }
        }
        Ok(())
    })();
    let duration_ms = started.elapsed().as_millis() as u64;
    match &res {
        Ok(()) => cad_observe::tracing::info!(
            component = "cad-lsp.transport",
            operation = "serve_stdio",
            duration_ms,
            "stdio LSP session exited cleanly"
        ),
        Err(err) => cad_observe::tracing::error!(
            component = "cad-lsp.transport",
            operation = "serve_stdio",
            code = cad_observe::codes::R016_IO_ERROR,
            error_type = "IoError",
            duration_ms,
            "{}",
            cad_observe::sanitize_message(&err.to_string())
        ),
    }
    res
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
