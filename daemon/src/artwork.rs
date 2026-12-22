//! Puts together the covers that a Sendspin server sends.
//!
//! The current specification announces an image and then sends it in parts. The library knows only
//! the older form, with the whole image in one message, and Music Assistant uses that form with it.
//! It takes the first bytes of every message for a time, so they are taken back here. Cancel
//! messages are too short for the library and never arrive; the next announcement replaces the image anyway.
//! TODO: use the library for this after https://github.com/Sendspin/sendspin-rs/issues/116.

/// Larger images are ignored. Those that this display asks for are far smaller.
const LARGEST: usize = 4 * 1024 * 1024;
const PART: u8 = 0;
const ANNOUNCEMENT: u8 = 2;

#[derive(Debug, PartialEq)]
pub enum Artwork {
    /// Another image is on its way and replaces one that waits for its time.
    Announced,
    /// To show at the server's time `at`. Empty for no image.
    Image { at: i64, image: Vec<u8> },
}

struct Transfer {
    at: i64,
    size: usize,
    received: usize,
    image: Vec<u8>,
}

#[derive(Default)]
pub struct Assembler {
    transfer: Option<Transfer>,
}

impl Assembler {
    /// Takes a message as the library read it: eight bytes as a time, and the rest.
    pub fn receive(&mut self, time: i64, rest: &[u8]) -> Option<Artwork> {
        let [kind, start @ ..] = time.to_be_bytes();
        // As a time, this would be thousands of years.
        if kind == ANNOUNCEMENT && rest.len() == 5 {
            let mut at = [0; 8];
            at[..7].copy_from_slice(&start);
            at[7] = rest[0];
            let (at, size) = (i64::from_be_bytes(at), u32::from_be_bytes([rest[1], rest[2], rest[3], rest[4]]) as usize);
            self.transfer = (size > 0).then(|| Transfer { at, size, received: 0, image: Vec::new() });
            return Some(if size > 0 { Artwork::Announced } else { Artwork::Image { at, image: Vec::new() } });
        }
        let Some(transfer) = self.transfer.as_mut().filter(|_| kind == PART) else {
            return (rest.len() <= LARGEST).then(|| Artwork::Image { at: time, image: rest.to_vec() });
        };
        transfer.received += start.len() + rest.len();
        if transfer.size <= LARGEST && transfer.received <= transfer.size {
            transfer.image.extend_from_slice(&start);
            transfer.image.extend_from_slice(rest);
        }
        if transfer.received < transfer.size {
            return None;
        }
        let Transfer { at, size, image, .. } = self.transfer.take()?;
        (image.len() == size).then_some(Artwork::Image { at, image })
    }

    /// Forgets an unfinished image.
    pub fn reset(&mut self) {
        self.transfer = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Splits a message the way the library does, after the byte with the channel.
    fn receive(assembler: &mut Assembler, message: &[u8]) -> Option<Artwork> {
        assembler.receive(i64::from_be_bytes(message[..8].try_into().unwrap()), &message[8..])
    }

    fn announcement(at: i64, size: u32) -> Vec<u8> {
        [&[ANNOUNCEMENT][..], &at.to_be_bytes(), &size.to_be_bytes()].concat()
    }

    fn part(data: &[u8]) -> Vec<u8> {
        [&[PART], data].concat()
    }

    #[test]
    fn puts_parts_together() {
        let mut assembler = Assembler::default();
        let image: Vec<u8> = (0..50).collect();
        assert_eq!(receive(&mut assembler, &announcement(1_234_567_890_123, 50)), Some(Artwork::Announced));
        assert_eq!(receive(&mut assembler, &part(&image[..30])), None);
        assert_eq!(receive(&mut assembler, &part(&image[30..])), Some(Artwork::Image { at: 1_234_567_890_123, image: image.clone() }));
        // An announcement ends what was unfinished.
        receive(&mut assembler, &announcement(1, 50));
        receive(&mut assembler, &part(&image[..30]));
        receive(&mut assembler, &announcement(2, 20));
        assert_eq!(receive(&mut assembler, &part(&image[..20])), Some(Artwork::Image { at: 2, image: image[..20].to_vec() }));
        assert_eq!(receive(&mut assembler, &announcement(3, 0)), Some(Artwork::Image { at: 3, image: Vec::new() }));
    }

    #[test]
    fn takes_whole_images_too() {
        let mut assembler = Assembler::default();
        let message = [&5_000_000_i64.to_be_bytes()[..], b"image"].concat();
        assert_eq!(receive(&mut assembler, &message), Some(Artwork::Image { at: 5_000_000, image: b"image".to_vec() }));
        assert_eq!(receive(&mut assembler, &6_i64.to_be_bytes()), Some(Artwork::Image { at: 6, image: Vec::new() }));
    }

    #[test]
    fn ignores_images_that_are_too_large_or_too_long() {
        let mut assembler = Assembler::default();
        receive(&mut assembler, &announcement(1, LARGEST as u32 + 1));
        for _ in 0..4 {
            assert_eq!(receive(&mut assembler, &part(&vec![0; LARGEST / 4])), None);
        }
        assert_eq!(receive(&mut assembler, &part(&[0; 8])), None);
        assert!(assembler.transfer.is_none());
        receive(&mut assembler, &announcement(1, 10));
        assert_eq!(receive(&mut assembler, &part(&[0; 11])), None);
        assert!(assembler.transfer.is_none());
    }
}
