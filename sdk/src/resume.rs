// Suspend can interrupt socket I/O. Retry below WebSocket framing so a
// partially written message never has to be queued a second time.
use std::io::{self, Read, Write};

pub(super) struct Resume<T>(pub(super) T);

fn retry<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match op() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

impl<T: Read> Read for Resume<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        retry(|| self.0.read(buf))
    }
}

impl<T: Write> Write for Resume<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        retry(|| self.0.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        retry(|| self.0.flush())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use io::ErrorKind::*;

    #[derive(Default)]
    struct Mock(Vec<u8>, bool, bool);

    impl Read for Mock {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !std::mem::replace(&mut self.1, true) {
                return Err(Interrupted.into());
            }
            self.0.as_slice().read(buf)
        }
    }

    impl Write for Mock {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.0.len() == 1 && !std::mem::replace(&mut self.2, true) {
                return Err(Interrupted.into());
            }
            self.0.write(&buf[..buf.len().min(1)])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn interrupted_read_and_partial_write() {
        let mut socket = Resume(Mock::default());
        assert_eq!(socket.write(b"ab").unwrap(), 1);
        assert_eq!(socket.write(b"b").unwrap(), 1);
        assert_eq!(socket.0.0, b"ab");
        let mut buf = [0; 2];
        assert_eq!(socket.read(&mut buf).unwrap(), 2);
        assert_eq!(&buf, b"ab");
    }

    #[test]
    fn other_errors_pass_through() {
        for kind in [TimedOut, WouldBlock, ConnectionReset, BrokenPipe] {
            let mut first = true;
            let result = retry(|| {
                assert!(first);
                first = false;
                Err::<(), _>(kind.into())
            });
            assert_eq!(result.unwrap_err().kind(), kind);
        }
    }
}
