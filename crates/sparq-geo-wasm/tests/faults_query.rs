use sparq_geo_wasm::GeoDataset;

#[test]
fn ask_through_dataset() {
    let data = GeoDataset::new("<urn:s> <urn:p> 1 .", "turtle").unwrap();
    let answer = data.query("ASK { <urn:s> <urn:p> 1 }", false).unwrap();
    assert_eq!(answer, r#"{"head":{},"boolean":true}"#);
}
