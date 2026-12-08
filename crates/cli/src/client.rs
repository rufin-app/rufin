use std::io::{self, BufRead, BufReader, Read, Write};

/// A connection to the running Rufin: the socket, or on Windows the pipe.
pub(crate) trait Connection: Read + Write {}
impl<T: Read + Write> Connection for T {}

/// `None` when no Rufin runs on this profile.
pub(crate) fn connect() -> io::Result<Option<Box<dyn Connection>>> {
    let Some(endpoint) = crate::endpoint() else {
        return Ok(None);
    };
    #[cfg(unix)]
    let connected = std::os::unix::net::UnixStream::connect(endpoint)
        .map(|stream| Box::new(stream) as Box<dyn Connection>);
    #[cfg(windows)]
    let connected = {
        // A pipe takes one client at a time; the next instance is there a moment later.
        const BUSY: i32 = 231;
        let started = std::time::Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&endpoint)
            {
                Err(error)
                    if error.raw_os_error() == Some(BUSY)
                        && started.elapsed() < std::time::Duration::from_secs(2) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                opened => break opened.map(|pipe| Box::new(pipe) as Box<dyn Connection>),
            }
        }
    };
    match connected {
        Ok(connection) => Ok(Some(connection)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Sends one request and returns the status with the body still to read: an events route
/// keeps sending until the reader is dropped.
pub(crate) fn request(
    mut connection: Box<dyn Connection>,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> io::Result<(u16, impl Read)> {
    // HTTP/1.0 ends a body by closing, so there is no chunking to undo.
    let mut head = format!("{method} {path} HTTP/1.0\r\nHost: rufin\r\n");
    if let Some(body) = body {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    head.push_str("\r\n");
    connection.write_all(head.as_bytes())?;
    connection.write_all(body.unwrap_or_default().as_bytes())?;
    connection.flush()?;
    let mut response = BufReader::new(connection);
    let mut line = String::new();
    response.read_line(&mut line)?;
    let status = line
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Rufin sent no answer"))?;
    loop {
        line.clear();
        if response.read_line(&mut line)? == 0 || line == "\r\n" {
            return Ok((status, response));
        }
    }
}
