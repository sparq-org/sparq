//! Deterministic synthetic dataset generator (a small WatDiv-flavoured social
//! graph): each entity is a `ex:Person` with a star of literal/IRI attributes
//! (name, age, city) plus several `ex:follows` edges, giving star joins, chains
//! and cycles (triangles) to exercise the different plan shapes.

/// Streams the same dataset as N-Triples to a file (both sparq and QLever load
/// N-Triples robustly), for the larger-scale QLever comparison. Avoids holding
/// the whole (multi-hundred-MB) document in memory.
pub fn write_nt(n: u32, path: &str) -> std::io::Result<usize> {
    write(n, path, false)
}

/// The dataset of `bench/sparql-features`, as N-Quads. The default graph is [`write_nt`]'s plus a
/// date and two labels with language tags per person. Each person's `ex:follows` edges are also in
/// one of ten named graphs, with a triple term (RDF 1.2) about each edge.
pub fn write_nq(n: u32, path: &str) -> std::io::Result<usize> {
    write(n, path, true)
}

fn write(n: u32, path: &str, features: bool) -> std::io::Result<usize> {
    use std::io::Write;
    let n = n.max(1);
    let follows_per = 4u32;
    let n_cities = (n / 10).max(1);
    let mut w = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut seed = 0x9E3779B97F4A7C15u64;
    let mut rng = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };
    let mut triples = 0usize;
    for i in 0..n {
        writeln!(w, "<http://ex/n{i}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Person> .")?;
        writeln!(w, "<http://ex/n{i}> <http://ex/name> \"name{i}\" .")?;
        writeln!(
            w,
            "<http://ex/n{i}> <http://ex/age> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
            20 + i % 80
        )?;
        writeln!(w, "<http://ex/n{i}> <http://ex/city> <http://ex/c{}> .", i % n_cities)?;
        triples += 4;
        if features {
            writeln!(
                w,
                "<http://ex/n{i}> <http://ex/joined> \"20{:02}-{:02}-{:02}T{:02}:30:15Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .",
                i % 25,
                1 + i % 12,
                1 + i % 28,
                i % 24
            )?;
            writeln!(w, "<http://ex/n{i}> <http://ex/label> \"Person {i}\"@en .")?;
            writeln!(w, "<http://ex/n{i}> <http://ex/label> \"Personne {i}\"@fr .")?;
            triples += 3;
        }
        for _ in 0..follows_per {
            let edge = format!("<http://ex/n{i}> <http://ex/follows> <http://ex/n{}>", rng() % n);
            writeln!(w, "{edge} .")?;
            triples += 1;
            if features {
                let graph = i % 10;
                writeln!(w, "{edge} <http://ex/g{graph}> .")?;
                writeln!(w, "<http://ex/n{i}> <http://ex/claims> <<( {edge} )>> <http://ex/g{graph}> .")?;
                triples += 2;
            }
        }
    }
    w.flush()?;
    Ok(triples)
}

/// Generates Turtle for `n` entities. The output is fully deterministic so the
/// two engines see byte-identical input and runs are reproducible.
pub fn generate(n: u32) -> String {
    let n = n.max(1);
    let follows_per = 4u32;
    let n_cities = (n / 10).max(1);

    // Pre-size: ~ (5 + follows_per) lines per entity, ~40 bytes each.
    let mut s = String::with_capacity(n as usize * (5 + follows_per as usize) * 40);
    s.push_str("@prefix ex: <http://ex/> .\n");

    let mut seed = 0x9E3779B97F4A7C15u64;
    let mut rng = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };

    for i in 0..n {
        s.push_str(&format!(
            "ex:n{i} a ex:Person ;\n  ex:name \"name{i}\" ;\n  ex:age {} ;\n  ex:city ex:c{} .\n",
            20 + i % 80,
            i % n_cities
        ));
        for _ in 0..follows_per {
            let t = rng() % n;
            s.push_str(&format!("ex:n{i} ex:follows ex:n{t} .\n"));
        }
    }
    s
}
