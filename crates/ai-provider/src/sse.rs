//! Incremental `text/event-stream` decoding with bounded line and event sizes.
use crate::ProviderError;
use crate::provider::protocol;

const LINE_LIMIT: usize = 256 * 1024;

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Event {
    pub name: String,
    pub data: String,
}

#[derive(Default)]
pub(crate) struct Decoder {
    line: Vec<u8>,
    name: String,
    data: String,
    has_data: bool,
}

impl Decoder {
    /// Feed bytes as they arrive and emit each complete event.
    pub fn feed(
        &mut self,
        bytes: &[u8],
        emit: &mut dyn FnMut(Event) -> Result<(), ProviderError>,
    ) -> Result<(), ProviderError> {
        for &b in bytes {
            if b == b'\n' {
                let mut line = std::mem::take(&mut self.line);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                self.line_complete(&line, emit)?;
            } else {
                if self.line.len() >= LINE_LIMIT {
                    return Err(protocol());
                }
                self.line.push(b);
            }
        }
        Ok(())
    }

    /// Dispatch a final event that was not followed by a blank line.
    pub fn finish(
        &mut self,
        emit: &mut dyn FnMut(Event) -> Result<(), ProviderError>,
    ) -> Result<(), ProviderError> {
        if !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.line_complete(&line, emit)?;
        }
        self.line_complete(b"", emit)
    }

    fn line_complete(
        &mut self,
        line: &[u8],
        emit: &mut dyn FnMut(Event) -> Result<(), ProviderError>,
    ) -> Result<(), ProviderError> {
        if line.is_empty() {
            if self.has_data {
                let event = Event {
                    name: std::mem::take(&mut self.name),
                    data: std::mem::take(&mut self.data),
                };
                self.has_data = false;
                return emit(event);
            }
            self.name.clear();
            return Ok(());
        }
        if line[0] == b':' {
            return Ok(());
        }
        let line = std::str::from_utf8(line).map_err(|_| protocol())?;
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.name = value.to_owned(),
            "data" => {
                if self.has_data {
                    self.data.push('\n');
                }
                if self.data.len() + value.len() > LINE_LIMIT {
                    return Err(protocol());
                }
                self.data.push_str(value);
                self.has_data = true;
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_split_across_chunks_and_line_endings() {
        let mut d = Decoder::default();
        let mut out = vec![];
        let mut emit = |e: Event| {
            out.push(e);
            Ok(())
        };
        for chunk in [
            &b"event: message_start\r\nda"[..],
            b"ta: {\"a\":1}\r\n\r\n: comment\n\ndata: x\ndata: y\n",
            b"\nevent: ping\ndata: {}",
        ] {
            d.feed(chunk, &mut emit).unwrap();
        }
        d.finish(&mut emit).unwrap();
        assert_eq!(
            out,
            [
                Event {
                    name: "message_start".into(),
                    data: "{\"a\":1}".into()
                },
                Event {
                    name: String::new(),
                    data: "x\ny".into()
                },
                Event {
                    name: "ping".into(),
                    data: "{}".into()
                },
            ]
        );
    }
}
