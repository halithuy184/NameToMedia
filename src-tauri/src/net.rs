use serde_json::Value;
use std::time::Duration;

/// Kaynak sitelere gönderilen tanıtım. Kullanıcı hakkında bilgi içermez.
/// Wikimedia iletişim adresi içeren tanıtıma dakikada 10 yerine 200 istek hakkı verir.
const USER_AGENT: &str = concat!(
    "NameToMedia/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/halithuy184/NameToMedia)"
);

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .expect("HTTP istemcisi kurulamadı")
}

/// Sunucunun istediği bekleme süresi, yoksa denemeye göre artan süre.
/// Bir dakikadan uzun bekleme istendiyse `None`: yeniden denemek sunucuyu yok saymak olur.
pub fn retry_delay(resp: &reqwest::Response, attempt: u32) -> Option<Duration> {
    let asked = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let secs = asked.unwrap_or(5 << attempt).max(1);
    (secs <= 60).then_some(Duration::from_secs(secs))
}

pub fn explain(e: reqwest::Error) -> String {
    if e.is_connect() {
        "İnternete bağlanılamadı.".into()
    } else if e.is_timeout() {
        "Sunucu zamanında yanıt vermedi.".into()
    } else {
        "Sunucudan beklenmeyen bir yanıt geldi.".into()
    }
}

/// Wikimedia dakikada 200 istek kabul eder; geniş aramalarda bu sınırın altında kalınır.
async fn wikimedia_budget() {
    use std::{collections::VecDeque, sync::Mutex, time::Instant};
    static SENT: Mutex<VecDeque<Instant>> = Mutex::new(VecDeque::new());
    const MINUTE: Duration = Duration::from_secs(60);
    loop {
        let wait = {
            let mut sent = SENT.lock().unwrap();
            while sent.front().is_some_and(|t| t.elapsed() >= MINUTE) {
                sent.pop_front();
            }
            if sent.len() < 170 {
                sent.push_back(Instant::now());
                return;
            }
            MINUTE.saturating_sub(sent[0].elapsed())
        };
        tokio::time::sleep(wait + Duration::from_millis(20)).await;
    }
}

pub async fn get_json(
    http: &reqwest::Client,
    url: &str,
    query: &[(&str, &str)],
) -> Result<Value, String> {
    // Wikimedia aynı anda en çok üç istek ister; 429 gelince de bekleme süresine uyulur.
    static WIKIMEDIA: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
    let _turn = match url.contains("openverse.org") {
        true => None,
        false => WIKIMEDIA.acquire().await.ok(),
    };
    for attempt in 0..3 {
        if _turn.is_some() {
            wikimedia_budget().await;
        }
        let resp = http
            .get(url)
            .query(query)
            .timeout(Duration::from_secs(25))
            .send()
            .await
            .map_err(explain)?;
        let status = resp.status();
        if (status.as_u16() == 429 || status.is_server_error()) && attempt < 2 {
            let Some(wait) = retry_delay(&resp, attempt) else {
                return Err("Kaynak site şu an yoğun, biraz sonra yeniden dene.".into());
            };
            tokio::time::sleep(wait).await;
            continue;
        }
        if !status.is_success() {
            return Err(format!("Sunucu isteği kabul etmedi ({}).", status.as_u16()));
        }
        let data: Value = resp.json().await.map_err(explain)?;
        // MediaWiki hataları (yoğunluk, istek sınırı) 200 koduyla da gelebilir.
        if let Some(code) = data["error"]["code"].as_str() {
            eprintln!("{url}: {code}");
            if attempt < 2 {
                tokio::time::sleep(Duration::from_secs(2 << attempt)).await;
                continue;
            }
            return Err("Kaynak site şu an yoğun, biraz sonra yeniden dene.".into());
        }
        return Ok(data);
    }
    Err("Sunucu şu an yoğun.".into())
}
