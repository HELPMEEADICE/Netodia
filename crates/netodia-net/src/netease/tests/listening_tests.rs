use netodia_testkit::http::{TestResponse, TestServer};

use super::*;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn start_and_duration_use_the_same_track_and_different_event_times() -> TestResult {
    let id = 4_000_000_001;
    let start = record(id, 240, ListenEvent::Started, 1_700_000_000)?;
    let fields: Value = serde_json::from_str(
        start.strip_prefix("1700000000\x01_plv\x01").ok_or(Error::InvalidResponse)?,
    )?;
    assert_eq!(fields["id"], "4000000001");
    assert_eq!(fields["sourceId"], fields["id"]);
    assert_eq!(fields["sourcetype"], "track");
    assert_eq!(fields["resource_time"], 240);
    assert_eq!(fields["app_mode"], 2);
    assert!(fields.get("time").is_none());
    for (duration, seconds, completed, resource_time, listened, end) in [
        (240, 67, false, 240, 67, "interrupt"),
        (240, 239, true, 240, 239, "playend"),
        (240, 320, true, 240, 240, "playend"),
        (0, 45, false, 45, 45, "interrupt"),
    ] {
        let event = ListenEvent::Finished { seconds, completed };
        let finish = record(id, duration, event, 1_700_000_400)?;
        let data: Value = serde_json::from_str(
            finish.strip_prefix("1700000400\x01_pld\x01").ok_or(Error::InvalidResponse)?,
        )?;
        assert_eq!(data["id"], fields["id"]);
        assert_eq!(data["app_mode"], 1);
        assert_eq!(data["end"], end);
        assert_eq!(data["time"], listened);
        assert_eq!(data["realtime"], listened);
        assert_eq!(data["resource_time"], resource_time);
    }
    assert!(record(0, 240, ListenEvent::Started, 1).is_err());
    assert!(record(id, 240, ListenEvent::Finished { seconds: 0, completed: false }, 1).is_err());
    Ok(())
}

#[tokio::test]
async fn upload_uses_the_signed_in_desktop_profile_and_exact_multipart_filename() -> TestResult {
    let http = reqwest::Client::builder().no_proxy().build()?;
    let client = Client::new(http);
    client
        .restore_cookie("MUSIC_U=test+token=; JSESSIONID-WYYY=session; MUSIC_A=guest; os=android")
        .await;
    let upload = {
        let cookies = client.cookies.read().await;
        let meta = profile(&cookies, client.device_id(), &client.wnmcid)?;
        assert_eq!(meta["os"], "pc");
        assert_eq!(meta["deviceId"], client.device_id());
        assert_eq!(meta["JSESSIONID-WYYY"], "session");
        assert_eq!(meta["MUSIC_U"], "test+token=");
        assert!(!meta.contains_key("MUSIC_A"));
        Upload::new(&meta, &record(42, 240, ListenEvent::Started, 1_700_000_000)?)?
    };
    let request = upload.request(&client.http, ep::CLIENT_LOG)?.build()?;
    assert_eq!(
        request.url().as_str(),
        "https://clientlog3.music.163.com/api/clientlog/encrypt/upload?multiupload=true"
    );
    assert!(request.headers()[COOKIE].is_sensitive());
    let name = upload.name.clone();
    let server = TestServer::start(move |_| {
        TestResponse::ok(json!({"code":200, "data":{"successfiles":[name]}}).to_string())
    })?;
    let url = server.base_url();
    client.send_listen(&upload, client.generation(), [&url, &url]).await?;
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let sent = &requests[0];
    assert_eq!(sent.method, "POST");
    assert_eq!(sent.header("Referer"), Some("https://music.163.com/di"));
    let cookie = sent.header("Cookie").ok_or(Error::InvalidResponse)?;
    assert!(cookie.contains("MUSIC_U=test+token="));
    assert!(cookie.contains("os=pc"));
    assert!(!cookie.contains("MUSIC_A="));
    assert!(sent.body_text().contains(&format!("name=\"file\"; filename=\"{}\"", upload.name)));
    assert!(sent.body_text().contains("\r\n\r\nNCBL"));
    assert!(!sent.body_text().contains("test+token="));
    Ok(())
}

#[test]
fn an_http_success_is_not_a_receipt_for_this_file() {
    for body in [
        r#"{"code":200,"data":"success"}"#,
        r#"{"code":200,"data":{"successfiles":[]}}"#,
        r#"{"code":200,"data":{"successfiles":["op_1234"]}}"#,
        r#"{"code":403,"data":{"successfiles":["op_123"]}}"#,
        "invalid",
    ] {
        assert!(check_receipt(body.as_bytes(), "op_123").is_err());
    }
}

#[tokio::test]
async fn an_unacknowledged_write_is_never_replayed_or_sent_under_another_account() -> TestResult {
    let client = Client::new(reqwest::Client::builder().no_proxy().build()?);
    let observed_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let event = ListenEvent::Finished { seconds: 12, completed: false };
    assert!(matches!(
        client.report_listen(42, 180, event, observed_at, client.generation()).await,
        Err(Error::Authentication)
    ));
    client.restore_cookie("MUSIC_U=test").await;
    let generation = client.generation();
    let upload = Upload::new(&BTreeMap::from([("MUSIC_U", "test")]), &record(42, 180, event, 1)?)?;
    let server = TestServer::start(|_| TestResponse::status(503))?;
    let url = server.base_url();
    assert!(matches!(
        client.send_listen(&upload, generation, [&url, &url]).await,
        Err(Error::Service(503))
    ));
    client.restore_cookie("MUSIC_U=other").await;
    assert!(matches!(
        client.send_listen(&upload, generation, [&url, &url]).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(server.requests().len(), 1);
    Ok(())
}
