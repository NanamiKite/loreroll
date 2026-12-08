//! The JSON and binary shapes frontends consume.

use std::sync::Arc;

use loreroll_core::model::{
    Anchor, AnchorConfidence, AnchorReason, AnchoredComment, AnchoredThread, CommentKey, DiffFile,
    DiffLine, FileStatus, Hunk, LineKind, LoreLocator, MessageSection, MsgId, PatchFallback,
    PatchLine, PatchSnapshot, SeriesSnapshot, ThreadOrigin, Trailer,
};

const GOLDEN: &str = r#"{
  "origin": {
    "lore": {
      "base_url": "https://lore.kernel.org",
      "inbox": "all",
      "msgid": "20261201120000.1234-2-dev@example.org"
    }
  },
  "series": [
    {
      "root": "20261201120000.1234-1-dev@example.org",
      "change_id": "20261201-frobnicate",
      "base_commit": "29beb21c21ada7207692b2d69fc58dcd15dab6e9",
      "version": 2,
      "expected_patches": 3,
      "subject": "frobnicator: add reset quirk",
      "patches": [
        {
          "patch_no": 2,
          "msgid": "20261201120000.1234-2-dev@example.org",
          "subject": "frobnicator: handle timeouts",
          "author": "Dev <dev@example.org>",
          "date": 1798785600,
          "message": [
            "Handle timeouts during reset."
          ],
          "notes": [],
          "trailers": [],
          "files": [
            {
              "path": "drivers/frob.c",
              "old_path": null,
              "status": "modified",
              "binary": false,
              "hunks": [
                {
                  "old_start": 120,
                  "old_count": 6,
                  "new_start": 120,
                  "new_count": 7,
                  "section": "frob_probe",
                  "lines": [
                    {
                      "id": 0,
                      "kind": "context",
                      "text": "\tret = frob_enable(f);",
                      "old_no": 120,
                      "new_no": 120
                    },
                    {
                      "id": 1,
                      "kind": "added",
                      "text": "\tif (ret)",
                      "old_no": null,
                      "new_no": 121
                    },
                    {
                      "id": 2,
                      "kind": "removed",
                      "text": "\treturn 0;",
                      "old_no": 121,
                      "new_no": null
                    }
                  ]
                }
              ]
            }
          ]
        }
      ],
      "trailers": [
        {
          "tag": "Reviewed-by",
          "value": "Rev <rev@example.org>",
          "from_msgid": "87r2@example.org",
          "author": "Rev <rev@example.org>"
        }
      ]
    }
  ],
  "comments": [
    {
      "msgid": "87r1@example.org",
      "segment": 0,
      "comment_key": "87r1@example.org#0000000000000000#0",
      "in_reply_to": "20261201120000.1234-2-dev@example.org",
      "author": "Rev <rev@example.org>",
      "date": 1798790000,
      "anchor": {
        "target": {
          "line": {
            "series": 0,
            "patch_no": 2,
            "path": "drivers/frob.c",
            "line": 1
          }
        },
        "confidence": "high",
        "reason": "unique_quote"
      },
      "text": "frob_reset() can sleep, so this must not run under the spinlock."
    },
    {
      "msgid": "87r3@example.org",
      "segment": 0,
      "comment_key": "87r3@example.org#0000000000000000#0",
      "in_reply_to": "20261201120000.1234-2-dev@example.org",
      "author": "Rev <rev@example.org>",
      "date": 1798790100,
      "anchor": {
        "target": {
          "file": {
            "series": 0,
            "patch_no": 2,
            "path": "drivers/frob.c"
          }
        },
        "confidence": "medium",
        "reason": "same_file_ambiguity"
      },
      "text": "Which locking context is this meant for?"
    },
    {
      "msgid": "87r0@example.org",
      "segment": 0,
      "comment_key": "87r0@example.org#0000000000000000#0",
      "in_reply_to": "20261201120000.1234-1-dev@example.org",
      "author": "Rev <rev@example.org>",
      "date": null,
      "anchor": {
        "target": {
          "series": {
            "series": 0
          }
        },
        "confidence": "low",
        "reason": "unbound"
      },
      "text": "Cover letter reads well."
    }
  ]
}"#;

fn line(id: u32, kind: LineKind, text: &str, old_no: Option<u32>, new_no: Option<u32>) -> DiffLine {
    DiffLine {
        id: id.into(),
        kind,
        text: text.into(),
        old_no,
        new_no,
    }
}

fn comment(
    msgid: &str,
    in_reply_to: Option<&str>,
    date: Option<i64>,
    anchor: Anchor,
    text: &str,
) -> AnchoredComment {
    AnchoredComment {
        msgid: MsgId::new(msgid),
        segment: 0,
        comment_key: CommentKey::new(format!("{msgid}#0000000000000000#0")),
        in_reply_to: in_reply_to.map(MsgId::new),
        author: Arc::from("Rev <rev@example.org>"),
        date,
        anchor,
        text: text.into(),
    }
}

fn sample() -> AnchoredThread {
    let patch_msgid = "20261201120000.1234-2-dev@example.org";
    AnchoredThread {
        origin: ThreadOrigin::Lore(LoreLocator {
            base_url: "https://lore.kernel.org".into(),
            inbox: "all".into(),
            msgid: MsgId::new(patch_msgid),
        }),
        series: vec![SeriesSnapshot {
            root: MsgId::new("20261201120000.1234-1-dev@example.org"),
            change_id: Some("20261201-frobnicate".into()),
            base_commit: Some("29beb21c21ada7207692b2d69fc58dcd15dab6e9".into()),
            version: 2,
            expected_patches: 3,
            subject: "frobnicator: add reset quirk".into(),
            patches: vec![PatchSnapshot {
                patch_no: 2,
                msgid: MsgId::new(patch_msgid),
                subject: "frobnicator: handle timeouts".into(),
                author: Arc::from("Dev <dev@example.org>"),
                date: Some(1798785600),
                message: vec!["Handle timeouts during reset.".into()],
                notes: Vec::new(),
                trailers: Vec::new(),
                files: vec![DiffFile {
                    path: "drivers/frob.c".into(),
                    old_path: None,
                    status: FileStatus::Modified,
                    binary: false,
                    hunks: vec![Hunk {
                        old_start: 120,
                        old_count: 6,
                        new_start: 120,
                        new_count: 7,
                        section: Some("frob_probe".into()),
                        lines: vec![
                            line(
                                0,
                                LineKind::Context,
                                "\tret = frob_enable(f);",
                                Some(120),
                                Some(120),
                            ),
                            line(1, LineKind::Added, "\tif (ret)", None, Some(121)),
                            line(2, LineKind::Removed, "\treturn 0;", Some(121), None),
                        ],
                    }],
                }],
            }],
            trailers: vec![Trailer {
                tag: "Reviewed-by".into(),
                value: "Rev <rev@example.org>".into(),
                from_msgid: MsgId::new("87r2@example.org"),
                author: Arc::from("Rev <rev@example.org>"),
            }],
        }],
        comments: vec![
            comment(
                "87r1@example.org",
                Some(patch_msgid),
                Some(1798790000),
                Anchor::high_line(
                    0,
                    2,
                    PatchLine::Diff {
                        path: "drivers/frob.c".into(),
                        line: 1.into(),
                    },
                ),
                "frob_reset() can sleep, so this must not run under the spinlock.",
            ),
            comment(
                "87r3@example.org",
                Some(patch_msgid),
                Some(1798790100),
                Anchor::file(0, 2, "drivers/frob.c"),
                "Which locking context is this meant for?",
            ),
            comment(
                "87r0@example.org",
                Some("20261201120000.1234-1-dev@example.org"),
                None,
                Anchor::series(Some(0)),
                "Cover letter reads well.",
            ),
        ],
    }
}

#[test]
fn json_shape_is_golden() {
    let json = serde_json::to_string_pretty(&sample()).expect("sample serializes");
    assert_eq!(json, GOLDEN);
}

#[test]
fn json_roundtrip_preserves_every_field() {
    let json = serde_json::to_string(&sample()).expect("sample serializes");
    let back: AnchoredThread = serde_json::from_str(&json).expect("sample deserializes");
    assert_eq!(back, sample());
}

#[test]
fn postcard_roundtrip_preserves_every_field() {
    let bytes = postcard::to_stdvec(&sample()).expect("sample serializes");
    let back: AnchoredThread = postcard::from_bytes(&bytes).expect("sample deserializes");
    assert_eq!(back, sample());
}

#[test]
fn serialization_is_deterministic() {
    let first = serde_json::to_string(&sample()).expect("sample serializes");
    let second = serde_json::to_string(&sample()).expect("sample serializes");
    assert_eq!(first, second);
    let first = postcard::to_stdvec(&sample()).expect("sample serializes");
    let second = postcard::to_stdvec(&sample()).expect("sample serializes");
    assert_eq!(first, second);
}

#[test]
fn absent_optional_values_serialize_as_null() {
    let json = serde_json::to_value(Anchor::series(None)).expect("anchor serializes");
    assert_eq!(
        json["target"],
        serde_json::json!({ "series": { "series": null } })
    );
}

#[test]
fn constructors_pair_confidence_with_target() {
    let diff = || PatchLine::Diff {
        path: "a.c".into(),
        line: 7.into(),
    };
    let prose = || PatchLine::Message {
        section: MessageSection::Notes,
        line_no: 3,
    };
    let cases = [
        (
            Anchor::high_line(0, 1, diff()),
            AnchorConfidence::High,
            AnchorReason::UniqueQuote,
        ),
        (
            Anchor::high_line(0, 1, prose()),
            AnchorConfidence::High,
            AnchorReason::UniqueQuote,
        ),
        (
            Anchor::medium_line(0, 1, diff()),
            AnchorConfidence::Medium,
            AnchorReason::ResolvedByContext,
        ),
        (
            Anchor::medium_line(0, 1, prose()),
            AnchorConfidence::Medium,
            AnchorReason::ResolvedByContext,
        ),
        (
            Anchor::truncated_line(0, 1, diff()),
            AnchorConfidence::Medium,
            AnchorReason::ContextTruncated,
        ),
        (
            Anchor::file(0, 1, "a.c"),
            AnchorConfidence::Medium,
            AnchorReason::SameFileAmbiguity,
        ),
        (
            Anchor::quoted_hunk(0, 1, "a.c", 0),
            AnchorConfidence::Medium,
            AnchorReason::QuotedBlock,
        ),
        (
            Anchor::quoted_file(0, 1, "a.c"),
            AnchorConfidence::Medium,
            AnchorReason::QuotedBlock,
        ),
        (
            Anchor::patch(0, 1, PatchFallback::TopPosting),
            AnchorConfidence::Low,
            AnchorReason::TopPosting,
        ),
        (
            Anchor::patch(0, 1, PatchFallback::QuoteNotFound),
            AnchorConfidence::Low,
            AnchorReason::QuoteNotFound,
        ),
        (
            Anchor::patch(0, 1, PatchFallback::AmbiguousQuote),
            AnchorConfidence::Low,
            AnchorReason::AmbiguousQuote,
        ),
        (
            Anchor::patch(0, 1, PatchFallback::QuotedBlock),
            AnchorConfidence::Low,
            AnchorReason::QuotedBlock,
        ),
        (
            Anchor::series(None),
            AnchorConfidence::Low,
            AnchorReason::Unbound,
        ),
        (
            Anchor::series(Some(0)),
            AnchorConfidence::Low,
            AnchorReason::Unbound,
        ),
        (
            Anchor::inherited(&Anchor::medium_line(0, 1, diff())),
            AnchorConfidence::Medium,
            AnchorReason::ReplyToComment,
        ),
        (
            Anchor::inherited(&Anchor::series(None)),
            AnchorConfidence::Low,
            AnchorReason::ReplyToComment,
        ),
    ];
    for (anchor, confidence, reason) in cases {
        assert_eq!(anchor.confidence(), confidence, "{anchor:?}");
        assert_eq!(anchor.reason(), reason, "{anchor:?}");
        assert!(anchor.is_valid(), "{anchor:?}");
        let json = serde_json::to_string(&anchor).expect("anchor serializes");
        let back: Anchor = serde_json::from_str(&json).expect("anchor deserializes");
        assert_eq!(back, anchor);
    }
}

#[test]
fn validity_check_rejects_a_mismatched_pair() {
    // The table in the Anchor docs is what frontends rely on; this is the pair it forbids.
    let smuggled = r#"{"target":{"file":{"series":0,"patch_no":1,"path":"a.c"}},"confidence":"high","reason":"unique_quote"}"#;
    let anchor: Anchor = serde_json::from_str(smuggled).expect("struct shape is valid");
    assert!(!anchor.is_valid());
}

#[test]
fn confidence_orders_from_least_to_most_certain() {
    assert!(AnchorConfidence::Low < AnchorConfidence::Medium);
    assert!(AnchorConfidence::Medium < AnchorConfidence::High);
}

/// A version's comments, placed against the series on the branch, as `--json` prints them.
const PLACED: &str = r#"{
  "patches": [
    {
      "same": {
        "patch_no": 1,
        "local": 1
      }
    },
    {
      "changed": {
        "patch_no": 2,
        "local": 0
      }
    },
    {
      "gone": {
        "patch_no": 3
      }
    }
  ],
  "comments": [
    {
      "comment": 0,
      "place": {
        "line": {
          "local": 1,
          "path": "drivers/frob.c",
          "line": 7
        }
      },
      "outdated": null
    },
    {
      "comment": 1,
      "place": {
        "commit_message": {
          "local": 0,
          "section": "notes",
          "line_no": 2
        }
      },
      "outdated": null
    },
    {
      "comment": 2,
      "place": {
        "file": {
          "local": 0,
          "path": "drivers/frob.h"
        }
      },
      "outdated": "line_gone"
    },
    {
      "comment": 3,
      "place": {
        "patch": {
          "local": 0
        }
      },
      "outdated": "line_ambiguous"
    },
    {
      "comment": 4,
      "place": {
        "patch": {
          "local": null
        }
      },
      "outdated": "patch_gone"
    },
    {
      "comment": 5,
      "place": "series",
      "outdated": null
    }
  ]
}"#;

#[test]
fn a_projection_is_json_in_this_shape() {
    use loreroll_core::model::DiffLineId;
    use loreroll_core::project::{Outdated, PatchPlace, Place, Placed, Projection};

    let projection = Projection {
        patches: vec![
            PatchPlace::Same {
                patch_no: 1,
                local: 1,
            },
            PatchPlace::Changed {
                patch_no: 2,
                local: 0,
            },
            PatchPlace::Gone { patch_no: 3 },
        ],
        comments: vec![
            Placed {
                comment: 0,
                place: Place::Line {
                    local: 1,
                    path: String::from("drivers/frob.c"),
                    line: DiffLineId::from(7),
                },
                outdated: None,
            },
            Placed {
                comment: 1,
                place: Place::CommitMessage {
                    local: 0,
                    section: MessageSection::Notes,
                    line_no: 2,
                },
                outdated: None,
            },
            Placed {
                comment: 2,
                place: Place::File {
                    local: 0,
                    path: String::from("drivers/frob.h"),
                },
                outdated: Some(Outdated::LineGone),
            },
            Placed {
                comment: 3,
                place: Place::Patch { local: Some(0) },
                outdated: Some(Outdated::LineAmbiguous),
            },
            Placed {
                comment: 4,
                place: Place::Patch { local: None },
                outdated: Some(Outdated::PatchGone),
            },
            Placed {
                comment: 5,
                place: Place::Series,
                outdated: None,
            },
        ],
    };

    let json = serde_json::to_string_pretty(&projection).expect("projection serializes");
    assert_eq!(json, PLACED);
    let back: Projection = serde_json::from_str(&json).expect("projection reads back");
    assert_eq!(back, projection);
}
