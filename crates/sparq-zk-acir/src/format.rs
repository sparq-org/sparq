//! Pinned ACIR MessagePack subset. Structs are tuples, enum variants are
//! single-entry maps and field elements are binary, big-endian words.
use crate::circuit::W;
use flate2::{write::GzEncoder, Compression};
use sparq_merkle_suite::poseidon::field_bytes;
use sparq_zk::Fr;
use std::io::Write;

#[derive(Default)]
pub(crate) struct Pack(pub Vec<u8>);

impl Pack {
    fn size(&mut self, n: usize, small: u8, wide: u8) {
        if n < 16 {
            self.0.push(small + n as u8);
        } else if n <= u16::MAX as usize {
            self.0.push(wide);
            self.0.extend((n as u16).to_be_bytes());
        } else {
            self.0.push(wide + 1);
            self.0.extend(u32::try_from(n).unwrap().to_be_bytes());
        }
    }
    pub fn array(&mut self, n: usize) {
        self.size(n, 0x90, 0xdc);
    }
    pub fn uint(&mut self, x: u32) {
        match x {
            0..128 => self.0.push(x as u8),
            128..256 => self.0.extend([0xcc, x as u8]),
            256..65536 => {
                self.0.push(0xcd);
                self.0.extend((x as u16).to_be_bytes());
            }
            _ => {
                self.0.push(0xce);
                self.0.extend(x.to_be_bytes());
            }
        }
    }
    pub fn text(&mut self, s: &str) {
        assert!(s.len() < 32);
        self.0.push(0xa0 + s.len() as u8);
        self.0.extend(s.as_bytes());
    }
    pub fn tag(&mut self, s: &str) {
        self.0.push(0x81);
        self.text(s);
    }
    pub fn field(&mut self, x: Fr) {
        self.0.extend([0xc4, 32]);
        self.0.extend(field_bytes(x));
    }
    pub fn input(&mut self, w: W) {
        self.tag("Witness");
        self.uint(w.0);
    }
    pub fn inputs(&mut self, ws: &[W]) {
        self.array(ws.len());
        for &w in ws {
            self.input(w);
        }
    }
    pub fn outputs(&mut self, ws: &[W]) {
        self.array(ws.len());
        for w in ws {
            self.uint(w.0);
        }
    }
    pub fn program(count: usize, ops: &Self, public: u32, private: &[W]) -> Self {
        let mut p = Pack(vec![3, 0x92, 0x91, 0x97]);
        p.text("main");
        p.uint(0);
        p.array(count);
        p.0.extend(&ops.0);
        p.outputs(private);
        p.array(public as usize);
        for i in 0..public {
            p.uint(i);
        }
        p.0.extend([0x90; 3]);
        p
    }
    pub fn witness(values: &[Fr]) -> Self {
        let mut p = Pack(vec![3, 0x91, 0x91, 0x92, 0]);
        p.size(values.len(), 0x80, 0xde);
        for (i, x) in values.iter().enumerate() {
            p.uint(i as u32);
            p.field(*x);
        }
        p
    }
    pub fn gzip(self) -> Vec<u8> {
        let mut writer = GzEncoder::new(Vec::new(), Compression::fast());
        writer.write_all(&self.0).unwrap();
        writer.finish().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use crate::circuit::{Circuit, ONE, ZERO};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use flate2::read::GzDecoder;
    use std::{fs, io::Read, process::Command};

    #[test]
    #[ignore = "requires pinned nargo"]
    fn square_matches_nargo_program_and_witness() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::create_dir(d.join("src")).unwrap();
        fs::write(
            d.join("Nargo.toml"),
            "[package]\nname=\"small\"\ntype=\"bin\"\nauthors=[]\n",
        )
        .unwrap();
        fs::write(
            d.join("src/main.nr"),
            "fn main(y:pub Field, x:Field){assert(x*x==y);}",
        )
        .unwrap();
        fs::write(d.join("Prover.toml"), "x=\"3\"\ny=\"9\"\n").unwrap();
        assert!(Command::new("nargo")
            .current_dir(d)
            .args(["execute", "small"])
            .status()
            .unwrap()
            .success());
        let program: serde_json::Value =
            serde_json::from_slice(&fs::read(d.join("target/small.json")).unwrap()).unwrap();
        let c = Circuit::default();
        let y = c.public(9u32.into());
        let x = c.input(3u32);
        c.assert_zero(Some((ONE, x, x)), &[(-ONE, y)], ZERO);
        c.check().unwrap();
        for (encoded, expected) in [
            (
                STANDARD
                    .decode(program["bytecode"].as_str().unwrap())
                    .unwrap(),
                c.bytecode(),
            ),
            (fs::read(d.join("target/small.gz")).unwrap(), c.witness()),
        ] {
            let mut decoded = Vec::new();
            GzDecoder::new(&encoded[..])
                .read_to_end(&mut decoded)
                .unwrap();
            assert_eq!(decoded, expected.0);
        }
    }
}
