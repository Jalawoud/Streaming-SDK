//! WinRT ToastGeneric payload. Only SDK-generated tokens are used as arguments.
use super::Notification;
use std::fmt::Write;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(super) fn xml(note: Notification<'_>) -> String {
    let mut xml = format!(
        r#"<toast launch="open"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual>"#,
        escape(note.title),
        escape(note.body)
    );
    if !note.actions.is_empty() || note.input.is_some() {
        xml.push_str("<actions>");
        if let Some(input) = note.input {
            write!(&mut xml, r#"<input id="text" type="text" placeHolderContent="{}"/><action content="{}" arguments="reply" hint-inputId="text"/>"#, escape(input.placeholder), escape(input.submit)).unwrap();
        }
        for (i, label) in note.actions.iter().enumerate() {
            write!(
                &mut xml,
                r#"<action content="{}" arguments="{i}"/>"#,
                escape(label)
            )
            .unwrap();
        }
        xml.push_str("</actions>");
    }
    xml.push_str("</toast>");
    xml
}

#[test]
fn text_is_not_markup_or_an_activation_argument() {
    let s = xml(Notification {
        title: "<test>",
        body: "x & y",
        actions: &["'", "b"],
        input: Some(super::TextInput {
            placeholder: "\"/>",
            submit: "OK",
        }),
    });
    assert!(s.contains("&lt;test&gt;</text><text>x &amp; y"));
    assert!(s.contains(r#"placeHolderContent="&quot;/&gt;""#));
    assert!(s.contains(r#"arguments="reply" hint-inputId="text""#));
    assert!(s.contains(r#"content="&apos;" arguments="0""#));
    assert!(s.ends_with(r#"arguments="1"/></actions></toast>"#));
}
