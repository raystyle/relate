use relate_model::folder_codec::CodecErrorKind;

use crate::Splices;

#[test]
fn a_splice_edits_raw_bytes_and_refuses_an_overlap() {
    let text = "id,name\n1,Ada\n2,Bob\n";
    let mut splices = Splices::new("t.csv", text);
    splices.splice(10..13, "\"Lovelace, Ada\"".into());
    splices.splice(14..20, String::new());
    splices.splice(20..20, "3,Eve\n".into());
    assert_eq!(
        splices.apply().unwrap(),
        "id,name\n1,\"Lovelace, Ada\"\n3,Eve\n"
    );
    let mut splices = Splices::new("t.csv", text);
    splices.splice(8..13, String::new());
    splices.splice(10..11, "x".into());
    let error = splices.apply().unwrap_err();
    assert_eq!(error.kind, CodecErrorKind::Unsupported);
    assert!(
        error.message.contains("t.csv: two changes overlap"),
        "{error}"
    );
}
