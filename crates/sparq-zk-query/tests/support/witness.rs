use serde_json::Value;

// The renderer uses only inline objects, arrays and JSON-compatible scalars.
// Preserve strings while converting its bare field names into JSON object keys.
pub fn parse(input: &str) -> serde_json::Map<String, Value> {
    input
        .lines()
        .map(|line| {
            let (name, value) = line.split_once(" = ").unwrap();
            let mut out = String::new();
            let bytes = value.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    let start = i;
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == b'\\' {
                            i += 2;
                        } else if bytes[i] == b'"' {
                            i += 1;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                    out.push_str(&value[start..i]);
                } else if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                    let start = i;
                    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                    let word = &value[start..i];
                    if word == "true" || word == "false" {
                        out.push_str(word);
                    } else {
                        out.push('"');
                        out.push_str(word);
                        out.push('"');
                    }
                } else {
                    out.push(if bytes[i] == b'=' {
                        ':'
                    } else {
                        bytes[i] as char
                    });
                    i += 1;
                }
            }
            (name.to_owned(), serde_json::from_str(&out).unwrap())
        })
        .collect()
}
