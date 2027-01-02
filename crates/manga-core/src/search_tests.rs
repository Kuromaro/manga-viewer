use super::*;
use crate::naming::ParsedBookName;
use std::path::PathBuf;

fn dummy_book(file_name: &str) -> MangaBookItem {
    MangaBookItem {
        path: PathBuf::from(format!(r"C:\Manga\{}", file_name)),
        file_name: file_name.to_string(),
        metadata: ParsedBookName {
            title: file_name.to_string(),
            keywords: Vec::new(),
        },
        file_size: 1024,
        modified_time: 0,
        page_count: Some(20),
        media_type: 0,
        thumbnail_path: None,
        cover_dhash: None,
    }
}

#[test]
fn test_extract_categorized_keywords_keeps_title_parentheses() {
    let kws1 = extract_categorized_keywords("[AAA (BBB, CCC)] XXXX (D) (EEE, FFF).zip", &[]);
    assert_eq!(
        kws1,
        vec![
            CategorizedKeyword {
                text: "AAA".to_string(),
                category: KeywordCategory::Circle,
                category_label: "サークル",
            },
            CategorizedKeyword {
                text: "BBB".to_string(),
                category: KeywordCategory::Author,
                category_label: "作　者",
            },
            CategorizedKeyword {
                text: "CCC".to_string(),
                category: KeywordCategory::Author,
                category_label: "作　者",
            },
            CategorizedKeyword {
                text: "XXXX (D)".to_string(),
                category: KeywordCategory::Title,
                category_label: "タイトル",
            },
            CategorizedKeyword {
                text: "EEE".to_string(),
                category: KeywordCategory::Tag,
                category_label: "タ　グ",
            },
            CategorizedKeyword {
                text: "FFF".to_string(),
                category: KeywordCategory::Tag,
                category_label: "タ　グ",
            },
        ]
    );

    let kws2 = extract_categorized_keywords("[BBB] XXXX (D) (EEE, FFF).zip", &[]);
    assert_eq!(
        kws2,
        vec![
            CategorizedKeyword {
                text: "BBB".to_string(),
                category: KeywordCategory::Author,
                category_label: "作　者",
            },
            CategorizedKeyword {
                text: "XXXX (D)".to_string(),
                category: KeywordCategory::Title,
                category_label: "タイトル",
            },
            CategorizedKeyword {
                text: "EEE".to_string(),
                category: KeywordCategory::Tag,
                category_label: "タ　グ",
            },
            CategorizedKeyword {
                text: "FFF".to_string(),
                category: KeywordCategory::Tag,
                category_label: "タ　グ",
            },
        ]
    );

    let kws3 = extract_categorized_keywords("(GGG) [BBB] XXXX (D) (EEE, FFF).zip", &[]);
    assert_eq!(
        kws3,
        vec![
            CategorizedKeyword {
                text: "GGG".to_string(),
                category: KeywordCategory::Classification,
                category_label: "分　類",
            },
            CategorizedKeyword {
                text: "BBB".to_string(),
                category: KeywordCategory::Author,
                category_label: "作　者",
            },
            CategorizedKeyword {
                text: "XXXX (D)".to_string(),
                category: KeywordCategory::Title,
                category_label: "タイトル",
            },
            CategorizedKeyword {
                text: "EEE".to_string(),
                category: KeywordCategory::Tag,
                category_label: "タ　グ",
            },
            CategorizedKeyword {
                text: "FFF".to_string(),
                category: KeywordCategory::Tag,
                category_label: "タ　グ",
            },
        ]
    );

    let kws4 = extract_categorized_keywords(
        "[BBB] XXXX (D) (EEE, FFF) [DL版].zip",
        &["DL版".to_string()],
    );
    assert_eq!(
        kws4,
        vec![
            CategorizedKeyword {
                text: "BBB".to_string(),
                category: KeywordCategory::Author,
                category_label: "作　者",
            },
            CategorizedKeyword {
                text: "XXXX (D)".to_string(),
                category: KeywordCategory::Title,
                category_label: "タイトル",
            },
            CategorizedKeyword {
                text: "EEE".to_string(),
                category: KeywordCategory::Tag,
                category_label: "タ　グ",
            },
            CategorizedKeyword {
                text: "FFF".to_string(),
                category: KeywordCategory::Tag,
                category_label: "タ　グ",
            },
        ]
    );
}

#[test]
fn test_extract_categorized_keywords_and_ng_regex() {
    let ng = vec!["DL版".to_string(), r"/\s*デジタル修正版$/i".to_string()];
    let kws = extract_categorized_keywords(
        "(同人誌) [サークルA (作者B)] テスト作品 デジタル修正版 [DL版].zip",
        &ng,
    );
    assert!(kws.iter().any(|k| k.category == KeywordCategory::Classification && k.text == "同人誌"));
    assert!(kws.iter().any(|k| k.category == KeywordCategory::Circle && k.text == "サークルA"));
    assert!(kws.iter().any(|k| k.category == KeywordCategory::Author && k.text == "作者B"));
    assert!(kws.iter().any(|k| k.category == KeywordCategory::Title && k.text == "テスト作品"));
    assert!(!kws.iter().any(|k| k.text == "DL版"));
}

#[test]
fn test_search_tokens_and_not() {
    let tokens = parse_search_tokens(r#"作者A "テスト 作品" -除外"#).unwrap();
    assert!(matches_search_tokens(
        &dummy_book("[作者A] テスト 作品.zip"),
        &tokens
    ));
    assert!(!matches_search_tokens(
        &dummy_book("[作者A] テスト 作品 (除外).zip"),
        &tokens
    ));
}

#[test]
fn test_search_tokens_or_and_precedence() {
    // OR は AND より優先度が高い: (作者A OR 作者B) AND 作品 -除外
    let tokens = parse_search_tokens("作者A OR 作者B 作品 -除外").unwrap();
    assert_eq!(
        tokens.include_groups,
        vec![
            vec!["作者a".to_string(), "作者b".to_string()],
            vec!["作品".to_string()],
        ]
    );
    assert_eq!(tokens.exclude, vec!["除外".to_string()]);
    assert!(matches_search_tokens(&dummy_book("[作者A] 作品1.zip"), &tokens));
    assert!(matches_search_tokens(&dummy_book("[作者B] 作品2.zip"), &tokens));
    assert!(!matches_search_tokens(&dummy_book("[作者C] 作品1.zip"), &tokens));
    assert!(!matches_search_tokens(&dummy_book("[作者A] 別物.zip"), &tokens));
    assert!(!matches_search_tokens(
        &dummy_book("[作者A] 作品1 (除外).zip"),
        &tokens
    ));

    // パイプ記法（スペースあり・なし両方）と 3 語以上の OR 連鎖
    let pipe = parse_search_tokens("foo|bar | baz").unwrap();
    assert_eq!(
        pipe.include_groups,
        vec![vec!["foo".to_string(), "bar".to_string(), "baz".to_string()]]
    );
    assert!(matches_search_tokens(&dummy_book("BAR.zip"), &pipe));
    assert!(!matches_search_tokens(&dummy_book("qux.zip"), &pipe));

    // 小文字 or および引用符内 OR / | は通常語として扱う
    let literal_or = parse_search_tokens(r#"or "A OR B" "x|y""#).unwrap();
    assert_eq!(
        literal_or.include_groups,
        vec![
            vec!["or".to_string()],
            vec!["a or b".to_string()],
            vec!["x|y".to_string()],
        ]
    );

    // 先頭・末尾・連続の OR / | は無視する
    assert!(parse_search_tokens("OR").is_none());
    assert!(parse_search_tokens("| ||").is_none());
    let edge = parse_search_tokens("OR alpha || OR beta |").unwrap();
    assert_eq!(
        edge.include_groups,
        vec![vec!["alpha".to_string(), "beta".to_string()]]
    );
}

#[test]
fn test_validate_file_name_and_clean() {
    assert!(validate_file_name("valid_name").is_ok());
    assert!(validate_file_name("bad:name").is_err());
    assert!(validate_file_name("CON.zip").is_err());
    assert!(validate_file_name("trail.").is_err());
    assert_eq!(
        format_clean_book_base_name("（同人誌）［ サークルA （ 作者B ） ］テスト作品"),
        "(同人誌) [サークルA (作者B)] テスト作品"
    );
}

#[test]
fn test_search_tokens_empty_whitespace_and_case_insensitive() {
    assert!(parse_search_tokens("").is_none());
    assert!(parse_search_tokens("   　  ").is_none());

    let tokens = parse_search_tokens("author_a　-sample").unwrap();
    assert!(matches_search_tokens(
        &dummy_book("[AUTHOR_A] Main Book.zip"),
        &tokens
    ));
    assert!(!matches_search_tokens(
        &dummy_book("[AUTHOR_A] Sample Book.zip"),
        &tokens
    ));
}

#[test]
fn test_extract_categorized_keywords_ignores_invalid_ng_regex() {
    let ng = vec!["/[unclosed".to_string(), "DL版".to_string()];
    let kws = extract_categorized_keywords("[作者A] 作品名 [DL版].zip", &ng);
    assert!(kws.iter().any(|k| k.text == "作者A"));
    assert!(kws.iter().any(|k| k.text == "作品名"));
    assert!(!kws.iter().any(|k| k.text == "DL版"));
}

#[test]
fn test_validate_file_name_edge_cases() {
    assert!(validate_file_name("").is_err());
    assert!(validate_file_name("   ").is_err());
    assert!(validate_file_name("NUL").is_err());
    assert!(validate_file_name("PRN.cbz").is_err());
    assert!(validate_file_name("a/b").is_err());
    assert!(validate_file_name("a*b").is_err());
    assert!(validate_file_name(&format!("{}.cbz", "a".repeat(251))).is_ok());
    assert!(validate_file_name(&format!("{}.cbz", "a".repeat(252))).is_err());
    assert!(validate_file_name("trail ").is_err());
}
