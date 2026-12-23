//! Writing pixel data in the Kitty graphics protocol.

use base64::{engine::general_purpose::STANDARD, Engine};

/// The most base64 a single escape sequence may carry.
const CHUNK_SIZE: usize = 4096;

/// What the terminal does with an image it is sent.
#[derive(Debug, Clone, Copy)]
pub enum Transmission {
    /// Draw it at the cursor, scaled to `cols` columns, or at its natural size.
    Display { cols: Option<u16> },
    /// Only keep it, under `id`, to be placed later.
    Store { id: u32 },
}

/// The escape sequences that send an RGBA8 image to the terminal, its data
/// split over as many as it takes.
pub fn transmit(rgba: &[u8], width: u32, height: u32, transmission: Transmission) -> String {
    let (action, param) = match transmission {
        Transmission::Display { cols: Some(cols) } => ('T', format!(",c={cols}")),
        Transmission::Display { cols: None } => ('T', String::new()),
        Transmission::Store { id } => ('t', format!(",i={id}")),
    };
    // Only the first sequence describes the image.
    let mut keys = format!("a={action},f=32,s={width},v={height}{param},q=2,");

    let b64 = STANDARD.encode(rgba);
    let mut out = String::with_capacity(b64.len());
    let mut chunks = b64.as_bytes().chunks(CHUNK_SIZE).peekable();
    while let Some(chunk) = chunks.next() {
        let chunk = std::str::from_utf8(chunk).expect("base64 is ASCII");
        let more = u8::from(chunks.peek().is_some());
        out.push_str(&format!("\x1b_G{keys}m={more};{chunk}\x1b\\"));
        keys.clear();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys of each escape sequence that sends a 40×40 image: 6400 bytes,
    /// 8536 in base64, so three chunks.
    fn headers(transmission: Transmission) -> Vec<String> {
        transmit(&[0; 40 * 40 * 4], 40, 40, transmission)
            .split("\x1b_G")
            .skip(1)
            .map(|sequence| sequence.split(';').next().unwrap().to_string())
            .collect()
    }

    #[test]
    fn every_chunk_but_the_last_is_marked_as_continued() {
        let display = headers(Transmission::Display { cols: Some(7) });
        assert_eq!(display, ["a=T,f=32,s=40,v=40,c=7,q=2,m=1", "m=1", "m=0"]);
        let natural = headers(Transmission::Display { cols: None });
        assert_eq!(natural[0], "a=T,f=32,s=40,v=40,q=2,m=1");
        let stored = headers(Transmission::Store { id: 9 });
        assert_eq!(stored, ["a=t,f=32,s=40,v=40,i=9,q=2,m=1", "m=1", "m=0"]);
    }

    #[test]
    fn an_image_that_fits_one_chunk_is_one_sequence() {
        let out = transmit(&[0; 4], 1, 1, Transmission::Store { id: 1 });
        assert_eq!(out, "\x1b_Ga=t,f=32,s=1,v=1,i=1,q=2,m=0;AAAAAA==\x1b\\");
    }
}
