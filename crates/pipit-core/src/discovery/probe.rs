use super::Protocol;
use crate::provider::{Endpoint, TlsMode};
use std::io;
use tokio::{
    io::{
        AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader,
    },
    net::TcpStream,
};
use tokio_native_tls::TlsConnector;

const MAX_LINE: u64 = 1024;
const MAX_LINES: usize = 64;
const EHLO: &[u8] = b"EHLO [127.0.0.1]\r\n";

pub(super) async fn verify(
    protocol: Protocol,
    endpoint: &Endpoint,
    stream: TcpStream,
    tls: &TlsConnector,
) -> io::Result<()> {
    let upgrade = endpoint.tls == TlsMode::Starttls;
    let mut stream = BufReader::new(stream);
    if upgrade {
        match protocol {
            Protocol::Imap => imap_starttls(&mut stream).await,
            Protocol::Smtp => smtp_starttls(&mut stream).await,
        }?;
        if !stream.buffer().is_empty() {
            return Err(invalid_reply());
        }
    }
    let stream = tls
        .connect(&endpoint.host, stream.into_inner())
        .await
        .map_err(io::Error::other)?;
    let mut stream = BufReader::new(stream);
    match protocol {
        Protocol::Imap => imap_capability(&mut stream, upgrade).await,
        Protocol::Smtp => smtp_ehlo(&mut stream, upgrade).await.map(|_| ()),
    }
}

async fn imap_starttls(stream: &mut BufReader<TcpStream>) -> io::Result<()> {
    imap_greeting(stream).await?;
    stream.write_all(b"P1 STARTTLS\r\n").await?;
    if imap_status(&read_line(stream).await?, b"P1 OK") {
        Ok(())
    } else {
        Err(invalid_reply())
    }
}

async fn imap_greeting(stream: &mut (impl AsyncBufRead + Unpin)) -> io::Result<()> {
    if imap_status(&read_line(stream).await?, b"* OK") {
        Ok(())
    } else {
        Err(invalid_reply())
    }
}

async fn imap_capability(
    stream: &mut BufReader<impl AsyncRead + AsyncWrite + Unpin>,
    upgraded: bool,
) -> io::Result<()> {
    if !upgraded {
        imap_greeting(stream).await?;
    }
    stream.write_all(b"P2 CAPABILITY\r\n").await?;
    let mut advertised = false;
    for _ in 0..MAX_LINES {
        let line = read_line(stream).await?;
        if imap_status(&line, b"P2 OK") && advertised {
            return Ok(());
        }
        if imap_status(&line, b"* CAPABILITY") {
            advertised |= line.split(|byte| *byte == b' ').any(|word| {
                word.eq_ignore_ascii_case(b"IMAP4rev1") || word.eq_ignore_ascii_case(b"IMAP4rev2")
            });
        } else if !line.starts_with(b"* ") {
            break;
        }
    }
    Err(invalid_reply())
}

fn imap_status(line: &[u8], status: &[u8]) -> bool {
    line.get(..status.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(status))
        && matches!(line.get(status.len()), Some(b' ') | None)
}

async fn smtp_starttls(stream: &mut BufReader<TcpStream>) -> io::Result<()> {
    if !smtp_ehlo(stream, false).await? {
        return Err(invalid_reply());
    }
    stream.write_all(b"STARTTLS\r\n").await?;
    smtp_reply(stream, b"220").await?;
    Ok(())
}

async fn smtp_ehlo(
    stream: &mut BufReader<impl AsyncRead + AsyncWrite + Unpin>,
    upgraded: bool,
) -> io::Result<bool> {
    if !upgraded {
        smtp_reply(stream, b"220").await?;
    }
    stream.write_all(EHLO).await?;
    smtp_reply(stream, b"250").await
}

async fn smtp_reply(stream: &mut (impl AsyncBufRead + Unpin), code: &[u8]) -> io::Result<bool> {
    let mut starttls = false;
    for _ in 0..MAX_LINES {
        let line = read_line(stream).await?;
        let rest = line.strip_prefix(code).ok_or_else(invalid_reply)?;
        let Some((&separator, text)) = rest.split_first() else {
            return Ok(starttls);
        };
        starttls |= text.eq_ignore_ascii_case(b"STARTTLS");
        match separator {
            b' ' => return Ok(starttls),
            b'-' => {}
            _ => break,
        }
    }
    Err(invalid_reply())
}

async fn read_line(input: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    input.take(MAX_LINE).read_until(b'\n', &mut line).await?;
    if !line.ends_with(b"\r\n") {
        return Err(invalid_reply());
    }
    line.truncate(line.len() - 2);
    Ok(line)
}

fn invalid_reply() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid mail protocol response")
}
