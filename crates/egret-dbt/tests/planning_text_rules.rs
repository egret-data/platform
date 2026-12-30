//! A NUL byte in a description is refused as `invalid_input`, not handed to Postgres (22021).

mod common;

use common::{Fixture, User};
use serde_json::{json, Value};

async fn setup() -> Fixture {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    fx
}

async fn create(fx: &Fixture, who: &User, body: Value) -> (axum::http::StatusCode, Value) {
    fx.send_json("POST", "/plan/issues", Some(who), true, &body.to_string())
        .await
}

async fn patch(fx: &Fixture, who: &User, n: i32, body: Value) -> (axum::http::StatusCode, Value) {
    fx.send_json(
        "PATCH",
        &format!("/plan/issues/{n}"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

#[tokio::test]
async fn nul_in_a_description_is_refused() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (status, body) = create(
        &fx,
        &writer,
        json!({"title": "NUL create", "description": "before\0after"}),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "invalid_input");
    let (status, body) = fx.send("GET", "/plan/issues/1", Some(&writer), true).await;
    assert_eq!(status, 404, "nothing was written: {body}");

    let (status, body) = create(&fx, &writer, json!({"title": "Plain"})).await;
    assert_eq!(status, 201, "{body}");
    let (status, body) = patch(
        &fx,
        &writer,
        1,
        json!({"description": "before\0after", "text_version": 1}),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "invalid_input");
    let (status, now) = fx.send("GET", "/plan/issues/1", Some(&writer), true).await;
    assert_eq!(status, 200, "{now}");
    assert_eq!(now["description"], "", "the description is unchanged");
    assert_eq!(now["text_version"], 1);
}

#[tokio::test]
async fn issue_titles_need_a_visible_character() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (status, made) = create(&fx, &writer, json!({"title": "Plain"})).await;
    assert_eq!(status, 201, "{made}");
    let n = made["number"].as_i64().unwrap() as i32;
    for bad in ["\u{200B}", "\u{3164}", "\u{200B}\u{3164}"] {
        let (status, body) = create(&fx, &writer, json!({"title": bad})).await;
        assert_eq!(status, 400, "{bad:?}: {body}");
        assert_eq!(body["code"], "invalid_input", "{bad:?}: {body}");
        let (status, body) = patch(&fx, &writer, n, json!({"title": bad})).await;
        assert_eq!(status, 400, "patch {bad:?}: {body}");
        assert_eq!(body["code"], "invalid_input", "patch {bad:?}: {body}");
    }
    let (status, body) = create(&fx, &writer, json!({"title": "\u{200B}ok\u{3164}"})).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["title"], "\u{200B}ok\u{3164}");
}

#[tokio::test]
async fn issue_titles_allow_joined_emoji_and_persian_and_refuse_control_or_bidi() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let emoji = "👩‍💻 ships the fix";
    let persian = "کار\u{200C}بر را بررسی کن";
    let flag = "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F} flag";
    for title in [emoji, persian, flag] {
        let (status, body) = create(&fx, &writer, json!({"title": title})).await;
        assert_eq!(status, 201, "{title:?}: {body}");
        assert_eq!(body["title"], title, "{body}");
    }
    // The same check applies to a title edit.
    let (status, body) = patch(&fx, &writer, 1, json!({"title": emoji, "text_version": 1})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["title"], emoji);

    for bad in [
        "two\nlines",
        "two\rlines",
        "nul\0byte",
        "right\u{202E}to left",
        "iso\u{2066}late",
        "iso\u{2069}late",
        "mark \u{061C} here",
    ] {
        let (status, body) = create(&fx, &writer, json!({"title": bad})).await;
        assert_eq!(status, 400, "{bad:?}: {body}");
        assert_eq!(body["code"], "invalid_input", "{bad:?}: {body}");
    }
}
