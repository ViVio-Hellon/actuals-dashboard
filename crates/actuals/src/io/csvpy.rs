//! Python の csv モジュール（既定の excel 方言）と同じ読み書き。
//!
//! 読み: 引用符 `"` で囲んだ欄は区切り・改行を含められ、`""` は `"` 1 つ。囲みの後ろの文字はそのまま足す
//! （strict=False と同じ）。囲んでいない欄の途中の `"` はただの文字。空の行は空のリスト。
//! 書き: QUOTE_MINIMAL（区切り・引用符・改行を含む欄だけ囲む）、行末は \r\n。

#[derive(PartialEq, Clone, Copy)]
enum St {
    StartRecord,
    StartField,
    InField,
    InQuoted,
    QuoteInQuoted,
}

pub fn read(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut st = St::StartRecord;
    let mut chars = text.chars().peekable();
    // Python は 1 行ずつ（\n・\r\n・\r で切った）読み、行末の改行で行を閉じる。囲みの中なら改行も欄の文字
    while let Some(c) = chars.next() {
        let nl = c == '\n' || c == '\r';
        match st {
            St::StartRecord | St::StartField => {
                if nl {
                    if st == St::StartField || !row.is_empty() {
                        row.push(std::mem::take(&mut field));
                    }
                    if c == '\r' && chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    out.push(std::mem::take(&mut row));
                    st = St::StartRecord;
                } else if c == '"' {
                    st = St::InQuoted;
                } else if c == delim {
                    row.push(std::mem::take(&mut field));
                    st = St::StartField;
                } else {
                    field.push(c);
                    st = St::InField;
                }
            }
            St::InField => {
                if nl {
                    row.push(std::mem::take(&mut field));
                    if c == '\r' && chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    out.push(std::mem::take(&mut row));
                    st = St::StartRecord;
                } else if c == delim {
                    row.push(std::mem::take(&mut field));
                    st = St::StartField;
                } else {
                    field.push(c);
                }
            }
            St::InQuoted => {
                if c == '"' {
                    st = St::QuoteInQuoted;
                } else {
                    field.push(c);
                }
            }
            St::QuoteInQuoted => {
                if c == '"' {
                    field.push('"');
                    st = St::InQuoted;
                } else if c == delim {
                    row.push(std::mem::take(&mut field));
                    st = St::StartField;
                } else if nl {
                    row.push(std::mem::take(&mut field));
                    if c == '\r' && chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    out.push(std::mem::take(&mut row));
                    st = St::StartRecord;
                } else {
                    field.push(c);
                    st = St::InField;
                }
            }
        }
    }
    // 最後の行（改行で終わらない）
    match st {
        St::StartRecord => {}
        _ => {
            row.push(field);
            out.push(row);
        }
    }
    out
}

fn quote(f: &str, delim: char) -> String {
    if f.contains(delim) || f.contains('"') || f.contains('\r') || f.contains('\n') {
        format!("\"{}\"", f.replace('"', "\"\""))
    } else {
        f.to_string()
    }
}

/// csv.writer().writerow と同じ 1 行（\r\n つき）
pub fn row(fields: &[String], delim: char) -> String {
    if fields.len() == 1 && fields[0].is_empty() {
        return "\"\"\r\n".into();
    }
    let mut s = fields.iter().map(|f| quote(f, delim)).collect::<Vec<_>>().join(&delim.to_string());
    s.push_str("\r\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_as_python_csv() {
        // python3 -c 'import csv,io;print(list(csv.reader(io.StringIO(t), delimiter="\t")))'
        assert_eq!(read("a\tb\n1\t2\n", '\t'), vec![vec!["a", "b"], vec!["1", "2"]]);
        assert_eq!(read("a\t\"x\ty\"\n\n\"q\"\"r\"z\tb\"c\r\nlast", '\t'),
                   vec![vec!["a", "x\ty"], vec![], vec!["q\"rz", "b\"c"], vec!["last"]]);
        assert_eq!(read("\"multi\nline\"\t2", '\t'), vec![vec!["multi\nline", "2"]]);
        assert_eq!(read("a\t\n\tb", '\t'), vec![vec!["a", ""], vec!["", "b"]]);
        assert_eq!(row(&["a".into(), "b,c".into(), "q\"".into(), "".into()], ','), "a,\"b,c\",\"q\"\"\",\r\n");
    }
}
