// SPDX-License-Identifier: MPL-2.0

//! Go `Writer.Reset` contract: a reset writer produces exactly the stream a
//! freshly constructed writer at the same level produces, so callers that
//! pool writers (Go's WOFF table compressor) keep byte-identical output.

use d2_rs_goflate::{flate, zlib};

fn inputs() -> Vec<Vec<u8>> {
    let mut seed = 0x9e37_79b9_u32;
    let mut noise = |n: usize| {
        (0..n)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> 24) as u8
            })
            .collect::<Vec<u8>>()
    };
    let text = b"the quick brown fox jumps over the lazy dog; ".repeat(2000);
    let mut mixed = noise(70_000);
    mixed.extend_from_slice(&text[..40_000]);
    vec![
        Vec::new(),
        b"a".to_vec(),
        b"hello hello hello".to_vec(),
        noise(100),
        noise(5_000),
        text.clone(),
        mixed,
        vec![0; 300_000],
        noise(200_000),
        text[..129].to_vec(),
    ]
}

fn fresh_zlib(level: i32, data: &[u8], flush: bool) -> Vec<u8> {
    let mut writer = zlib::Writer::with_level(Vec::new(), level).unwrap();
    writer.write(data).unwrap();
    if flush {
        writer.flush().unwrap();
    }
    writer.close().unwrap();
    writer.into_inner()
}

#[test]
fn reset_zlib_writer_matches_a_fresh_writer_at_every_level() {
    let inputs = inputs();
    for level in -2..=9 {
        for flush in [false, true] {
            let mut pooled = zlib::Writer::with_level(Vec::new(), level).unwrap();
            // Many rounds, in both orders, so retained Huffman tables and the
            // fast encoders' advancing history offset are exercised. These
            // inputs stay far below the bufferReset wrap threshold.
            for round in 0..6 {
                for (index, data) in inputs.iter().enumerate() {
                    let data = if round % 2 == 0 {
                        data
                    } else {
                        &inputs[inputs.len() - 1 - index]
                    };
                    pooled.reset(Vec::new());
                    pooled.write(data).unwrap();
                    if flush {
                        pooled.flush().unwrap();
                    }
                    pooled.close().unwrap();
                    let reused = std::mem::take(pooled.get_mut());
                    assert_eq!(
                        reused,
                        fresh_zlib(level, data, flush),
                        "level {level} flush {flush} round {round} input {index}"
                    );
                }
            }
        }
    }
}

#[test]
fn reset_flate_writer_matches_a_fresh_writer() {
    let inputs = inputs();
    for level in [-2, 0, 1, 5, 6, 9] {
        let mut pooled = flate::Writer::new(Vec::new(), level).unwrap();
        for (index, data) in inputs.iter().chain(inputs.iter().rev()).enumerate() {
            pooled.reset(Vec::new());
            pooled.write(data).unwrap();
            pooled.close().unwrap();
            let mut fresh = flate::Writer::new(Vec::new(), level).unwrap();
            fresh.write(data).unwrap();
            fresh.close().unwrap();
            assert_eq!(
                pooled.get_ref(),
                fresh.get_ref(),
                "level {level} input {index}"
            );
        }
    }
}
