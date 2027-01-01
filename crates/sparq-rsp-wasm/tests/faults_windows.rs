use sparq_rsp_wasm::Rsp;

const SELECT: &str = "SELECT ?v WHERE { ?s <urn:p> ?v }";

#[test]
fn end_beyond_safe_integer_is_lossless() {
    let mut q = Rsp::select(SELECT, 3.0, 3.0, 0.0, "r").unwrap();
    q.push("<urn:s>", "<urn:p>", "42", 9_007_199_254_740_991.0)
        .unwrap();
    let tail = q.flush().unwrap();
    assert!(
        tail.starts_with(r#"[{"start":9007199254740990,"end":"9007199254740993","#),
        "{tail}"
    );
}

#[test]
fn safe_end_is_numeric() {
    let mut q = Rsp::select(SELECT, 1.0, 1.0, 0.0, "rstream").unwrap();
    q.push("<urn:s>", "<urn:p>", "1", 9_007_199_254_740_990.0)
        .unwrap();
    assert!(q.flush().unwrap().contains(r#""end":9007199254740991,"#));
}

#[test]
fn gap_closes_two_windows_and_late_arrivals_are_counted() {
    let mut q = Rsp::select(SELECT, 10.0, 10.0, 2.0, "DSTREAM").unwrap();
    assert_eq!(q.sparql(), SELECT);
    assert_eq!(q.push("<urn:s>", "<urn:p>", "1", 0.0).unwrap(), "[]");
    let batch = q.push("<urn:s>", "<urn:p>", "2", 22.0).unwrap();
    assert!(batch.starts_with(r#"[{"start":0,"end":10,"#), "{batch}");
    assert!(batch.contains(r#"}}},{"start":10,"end":20,"#), "{batch}");
    assert!(batch.contains(r#""value":"1""#), "{batch}");
    assert_eq!(q.late_dropped(), 0.0);
    assert_eq!(q.push("<urn:s>", "<urn:p>", "3", 19.0).unwrap(), "[]");
    assert_eq!(q.late_dropped(), 1.0);
    q.flush().unwrap();
    assert_eq!(q.flush().unwrap(), "[]");
}
