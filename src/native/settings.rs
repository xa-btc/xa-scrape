use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
use xa_scrape::HTTP;

pub const HIGHLIGHTS_FILE: &str = "monitor-data/color-highlights.json";
pub fn border_highlights(root: &Path) -> bool {
    read(&root.join(HIGHLIGHTS_FILE))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}
pub fn directory() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("XA Scrape")
}
fn dpapi(mut input: Vec<u8>, encrypt: bool) -> Result<Vec<u8>> {
    let source = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    unsafe {
        let ok = if encrypt {
            CryptProtectData(&source, null(), null(), null_mut(), null(), 1, &mut out)
        } else {
            CryptUnprotectData(&source, null_mut(), null(), null_mut(), null(), 1, &mut out)
        };
        ensure!(ok != 0, "Windows credential protection failed");
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(bytes)
    }
}
fn protect(s: &str) -> Result<String> {
    Ok(hex::encode(dpapi(
        s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        true,
    )?))
}
fn decrypt(v: &Value) -> Result<String> {
    let bytes = dpapi(
        hex::decode(v.as_str().context("Missing credential")?)?,
        false,
    )?;
    Ok(String::from_utf16(
        &bytes
            .chunks_exact(2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .collect::<Vec<_>>(),
    )?)
}
pub fn read(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(text.trim_start_matches('\u{feff}'))?)
}
pub fn atomic(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let dir = path.parent().context("Missing directory")?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.flush()?;
    file.persist(path)?;
    Ok(())
}
fn api(url: &str, body: Value) -> Result<Value> {
    let r = HTTP
        .post(url)
        .json(&body)
        .send()
        .map_err(|e| e.without_url())?;
    ensure!(
        r.status().is_success(),
        "Service returned HTTP {}",
        r.status()
    );
    Ok(r.json().map_err(|e| e.without_url())?)
}
fn tg(token: &str, method: &str, body: Value) -> Result<Value> {
    let data = api(
        &format!("https://api.telegram.org/bot{token}/{method}"),
        body,
    )?;
    ensure!(data["ok"] == true, "Telegram rejected the request");
    Ok(data["result"].clone())
}
pub fn save_telegram(token: &str, channel: &str) -> Result<()> {
    ensure!(
        token
            .split_once(':')
            .is_some_and(|(n, k)| n.parse::<u64>().is_ok()
                && !k.is_empty()
                && k.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')),
        "Invalid bot token"
    );
    let channel = format!("@{}", channel.trim().trim_start_matches('@'));
    ensure!(
        channel.len() > 1
            && channel[1..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "Enter a channel username"
    );
    let bot = tg(token, "getMe", json!({}))?;
    let chat = tg(token, "getChat", json!({"chat_id":channel}))?;
    ensure!(
        chat["type"] == "channel"
            && chat["username"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&channel[1..])),
        "Channel verification failed"
    );
    let member = tg(
        token,
        "getChatMember",
        json!({"chat_id":chat["id"],"user_id":bot["id"]}),
    )?;
    ensure!(
        member["status"] == "administrator" && member["can_post_messages"] == true,
        "Enable Post Messages in the selected channel"
    );
    atomic(
        &directory().join("telegram.json"),
        &serde_json::to_vec(
            &json!({"protectedToken":protect(token)?,"channel":channel,"chatId":chat["id"].to_string()}),
        )?,
    )
}
fn valid_hook(url: &str) -> bool {
    url.strip_prefix("https://discord.com/api/webhooks/")
        .and_then(|s| s.split_once('/'))
        .is_some_and(|(id, key)| {
            id.parse::<u64>().is_ok()
                && !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        })
}
pub fn save_discord(url: &str, kind: &str, id: &str) -> Result<()> {
    ensure!(
        valid_hook(url)
            && matches!(kind, "user" | "role")
            && (17..=20).contains(&id.len())
            && id.parse::<u64>().is_ok(),
        "Check webhook URL and mention ID"
    );
    atomic(
        &directory().join("discord.json"),
        &serde_json::to_vec(
            &json!({"protectedWebhook":protect(url)?,"mentionType":kind,"mentionId":id}),
        )?,
    )
}
pub fn telegram_photo(
    endpoint: &str,
    chat: &str,
    caption: &str,
    id: &str,
    png: Vec<u8>,
) -> Result<()> {
    use reqwest::blocking::multipart::{Form, Part};
    let form = Form::new()
        .text("chat_id", chat.to_owned())
        .text("caption", caption.to_owned())
        .part(
            "photo",
            Part::bytes(png)
                .file_name(format!("{id}.png"))
                .mime_str("image/png")?,
        );
    let response = HTTP
        .post(endpoint)
        .multipart(form)
        .send()
        .map_err(|e| e.without_url())?;
    ensure!(
        response.status().is_success(),
        "Telegram returned HTTP {}",
        response.status()
    );
    let data: Value = response.json().map_err(|e| e.without_url())?;
    let receipt = &data["result"];
    ensure!(
        data["ok"] == true
            && receipt["message_id"].is_i64()
            && receipt["chat"]["id"].to_string() == chat
            && receipt["photo"].as_array().is_some_and(|v| !v.is_empty()),
        "Telegram photo receipt unavailable"
    );
    Ok(())
}
pub fn notify(
    service: &str,
    author: &str,
    id: &str,
    summary: &str,
    photo: Option<Vec<u8>>,
) -> Result<()> {
    let cfg = read(&directory().join(format!("{service}.json")))?;
    let text = format!(
        "Possible deletion by @{author}. The post was unavailable in two hourly checks.\nhttps://x.com/{author}/status/{id}"
    );
    let excerpt = summary.chars().take(1500).collect::<String>();
    if service == "telegram" {
        let chat = cfg["chatId"].as_str().context("Missing Telegram chat")?;
        let token = decrypt(&cfg["protectedToken"])?;
        telegram_photo(
            &format!("https://api.telegram.org/bot{token}/sendPhoto"),
            chat,
            &format!("Deletion detected\nhttps://x.com/{author}/status/{id}"),
            id,
            photo.context("Missing archived card")?,
        )?;
    } else {
        discord_message(&cfg, &text, &excerpt)?;
    }
    Ok(())
}
pub fn count_notice(service: &str, text: &str) -> Result<()> {
    let cfg = read(&directory().join(format!("{service}.json")))?;
    if service == "telegram" {
        let token = decrypt(&cfg["protectedToken"])?;
        let chat = cfg["chatId"].as_str().context("Missing Telegram chat")?;
        let receipt = tg(&token, "sendMessage", json!({"chat_id":chat,"text":text}))?;
        ensure!(
            receipt["message_id"].is_i64() && receipt["chat"]["id"].to_string() == chat,
            "Missing Telegram receipt"
        );
        Ok(())
    } else {
        discord_message(&cfg, "Account post count decreased", text)
    }
}
fn discord_message(cfg: &Value, text: &str, excerpt: &str) -> Result<()> {
    let url = decrypt(&cfg["protectedWebhook"])?;
    ensure!(valid_hook(&url), "Invalid Discord destination");
    let role = cfg["mentionType"] == "role";
    let id = cfg["mentionId"].as_str().context("Missing mention")?;
    let prefix = if role { "&" } else { "" };
    let key = if role { "roles" } else { "users" };
    let receipt = api(
        &format!("{url}?wait=true"),
        json!({"content":format!("<@{prefix}{id}> {text}"),"allowed_mentions":{"parse":[] ,(key):[id]},"embeds":[{"description":excerpt}]}),
    )?;
    ensure!(receipt["id"].is_string(), "Discord receipt unavailable");
    Ok(())
}
pub fn send_test(root: &Path, service: &str) -> Result<String> {
    let cfg = read(&directory().join(format!("{service}.json")))?;
    let label = "Test message from XA Scrape";
    if service == "telegram" {
        let chat = cfg["chatId"].as_str().context("Missing Telegram chat")?;
        let token = decrypt(&cfg["protectedToken"])?;
        let sample = json!({"author":"example","display_name":"Example post","summary":"This sample card verifies Telegram photo delivery.","images":[]});
        let png = super::render::png(root, &sample, false)?;
        telegram_photo(
            &format!("https://api.telegram.org/bot{token}/sendPhoto"),
            chat,
            label,
            "test",
            png,
        )?;
    } else {
        discord_message(&cfg, label, "Testing the configured Discord mention.")?;
    }
    Ok(format!("Test message delivered to {service}."))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn telegram_uploads_card_caption_and_requires_photo_receipt() {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            thread,
        };
        let root = tempfile::tempdir().unwrap();
        let post = json!({"author":"example","summary":"Archived text","images":[]});
        let bytes = super::super::render::png(root.path(), &post, false).unwrap();
        for success in [true, false] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let endpoint = format!("http://{}/sendPhoto", listener.local_addr().unwrap());
            let expected = bytes.clone();
            let server = thread::spawn(move || {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&sock);
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line.trim().is_empty() {
                        break;
                    }
                    headers.push_str(&line);
                }
                assert!(headers.starts_with("POST /sendPhoto "));
                let headers = headers.to_lowercase();
                let length: usize = headers
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let fields = String::from_utf8_lossy(&body);
                assert!(fields.contains(
                    "name=\"caption\"\r\n\r\nDeletion detected\nhttps://x.com/example/status/123"
                ));
                assert!(fields.contains("name=\"chat_id\"\r\n\r\n-100123"));
                assert!(fields.contains("name=\"photo\"; filename=\"123.png\""));
                assert!(body.windows(expected.len()).any(|s| s == expected));
                let result=json!({"ok":true,"result":{"message_id":123,"chat":{"id":-100123},"photo":if success {vec![json!({"file_id":"photo"})]}else{vec![]}}}).to_string();
                write!(
                    sock,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    result.len(),
                    result
                )
                .unwrap();
            });
            let outcome = telegram_photo(
                &endpoint,
                "-100123",
                "Deletion detected\nhttps://x.com/example/status/123",
                "123",
                bytes.clone(),
            );
            server.join().unwrap();
            assert_eq!(outcome.is_ok(), success);
        }
    }
    #[test]
    fn windows_credentials_round_trip() {
        let cipher = protect("private fixture").unwrap();
        assert_eq!(decrypt(&json!(cipher)).unwrap(), "private fixture");
    }
}
