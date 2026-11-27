//! ZXTouch HTTP/2 confirmation for an already accepted FileTransfer Photos delete.
use crate::phone_http::PhoneHttpClient;
use serde_json::json;
use std::time::Duration;

pub(crate) struct Confirmation {
    task: tokio::task::JoinHandle<()>,
    progress: tokio::sync::watch::Receiver<&'static str>,
}
impl Confirmation {
    pub(crate) fn progress(&mut self) -> Option<&'static str> {
        self.progress
            .has_changed()
            .unwrap_or(false)
            .then(|| *self.progress.borrow_and_update())
    }

    pub(crate) fn cancel(&self) {
        self.task.abort();
    }
}
impl Drop for Confirmation {
    fn drop(&mut self) {
        self.task.abort();
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct ButtonPoint {
    x: f64,
    y: f64,
}
struct TextBox<'a> {
    text: &'a str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn button(text: &str) -> Option<ButtonPoint> {
    let boxes: Vec<_> = text
        .split(";;")
        .filter_map(|line| {
            let fields: Vec<_> = line.split(",,").collect();
            if fields.len() != 5 {
                return None;
            }
            let values: Vec<f64> = fields[1..]
                .iter()
                .map(|v| v.parse().ok())
                .collect::<Option<_>>()?;
            if values.iter().any(|v| !v.is_finite() || *v < 0.)
                || values[2] <= 0.
                || values[3] <= 0.
            {
                return None;
            }
            Some(TextBox {
                text: fields[0].trim(),
                x: values[0],
                y: values[1],
                w: values[2],
                h: values[3],
            })
        })
        .collect();
    // Button labels are localized. Match the Photos requester above a single
    // side-by-side button row, then use the right button's relative position.
    let mut candidates = Vec::new();
    let mut english_candidates = Vec::new();
    for left in &boxes {
        for right in &boxes {
            let (lx, ly) = (left.x + left.w / 2., left.y + left.h / 2.);
            let (rx, ry) = (right.x + right.w / 2., right.y + right.h / 2.);
            if left.x + left.w >= right.x || (ly - ry).abs() > left.h.max(right.h) / 2. {
                continue;
            }
            let header: Vec<_> = boxes
                .iter()
                .filter(|b| b.y + b.h + 2. * left.h.max(right.h) < left.y.min(right.y))
                .collect();
            // Anchor the paragraph to the requester, excluding desktop labels
            // visible behind the translucent dialog. Their rows are not buttons.
            let anchors: Vec<_> = header
                .iter()
                .copied()
                .filter(|b| {
                    let normalized: String = b
                        .text
                        .to_lowercase()
                        .chars()
                        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '\u{ad}'))
                        .collect();
                    normalized.contains("trollvnc")
                })
                .collect();
            if anchors.len() != 1 {
                continue;
            }
            let anchor = anchors[0];
            let header: Vec<_> = header
                .into_iter()
                .filter(|b| {
                    let center = b.x + b.w / 2.;
                    center >= anchor.x
                        && center <= anchor.x + anchor.w
                        && b.y >= anchor.y - 3. * anchor.h
                        && b.y <= anchor.y + 6. * anchor.h
                })
                .collect();
            let text = header
                .iter()
                .map(|b| b.text)
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            let requester: String = text
                .chars()
                .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '\u{ad}'))
                .collect();
            if requester.matches("trollvncserver").count() != 1
                || !["photo", "foto", "照片", "相片", "写真", "사진", "фото"]
                    .iter()
                    .any(|word| text.contains(word))
                || ![
                    "delete", "supprim", "lösch", "elimin", "apag", "exclu", "删除", "刪除",
                    "削除", "삭제", "удал",
                ]
                .iter()
                .any(|word| text.contains(word))
            {
                continue;
            }
            let min_x = header.iter().map(|b| b.x).fold(f64::INFINITY, f64::min);
            let max_x = header
                .iter()
                .map(|b| b.x + b.w)
                .fold(f64::NEG_INFINITY, f64::max);
            let center = (min_x + max_x) / 2.;
            if min_x <= lx && lx < center && center < rx && rx <= max_x {
                let point = ButtonPoint { x: rx, y: ry };
                candidates.push(point);
                // The translucent alert can expose other side-by-side rows.
                // Prefer its exact English button pair after all requester,
                // deletion intent and geometry checks above have passed.
                let deny = left.text.replace('’', "'");
                if deny.eq_ignore_ascii_case("don't allow")
                    && right.text.eq_ignore_ascii_case("delete")
                {
                    english_candidates.push(point);
                }
            }
        }
    }
    // Multiple matching English rows are ambiguous too; do not fall back.
    if !english_candidates.is_empty() {
        return (english_candidates.len() == 1).then(|| english_candidates[0]);
    }
    // Ambiguous geometry is left for manual confirmation, never guessed.
    if candidates.len() == 1 {
        candidates.pop()
    } else {
        None
    }
}

// Screen pixels, with an exclusive right/bottom edge. No full-screen OCR is needed.
fn confirmation_region(frame: &serde_json::Value) -> Result<[u64; 4], String> {
    let width = frame["width"].as_u64().filter(|v| (4..=16384).contains(v));
    let height = frame["height"].as_u64().filter(|v| (4..=16384).contains(v));
    let orientation = frame["orientation"].as_u64().filter(|v| *v <= 3);
    let (Some(width), Some(height), Some(_)) = (width, height, orientation) else {
        return Err("OCR frame metadata missing or invalid".into());
    };
    let x = width * 15 / 100;
    let y = height * 25 / 100;
    Ok([x, y, width * 85 / 100 - x, height * 75 / 100 - y])
}

async fn region_ocr(
    client: &PhoneHttpClient,
    languages: &str,
    region: [u64; 4],
) -> Result<serde_json::Value, String> {
    let [x, y, width, height] = region;
    let (status, response) = client
        .json(
            "/api/device/ocr",
            &json!({"fields":["1",format!("{x},,{y},,{width},,{height}"),"","0.008","0",languages,"1",""]}),
        )
        .await?;
    if status != 200 {
        return Err(format!("Photos confirmation OCR rejected: HTTP {status}"));
    }
    Ok(response)
}

async fn recognize(
    client: &PhoneHttpClient,
    languages: &str,
) -> Result<Option<(ButtonPoint, serde_json::Value)>, String> {
    // A one-pixel OCR supplies current native dimensions/orientation without
    // recognizing background apps. Only the central alert region is then read.
    let probe = region_ocr(client, languages, [0, 0, 1, 1]).await?;
    let region = confirmation_region(&probe["frame"])?;
    let response = region_ocr(client, languages, region).await?;
    confirmation_region(&response["frame"])?;
    if response["frame"] != probe["frame"] {
        // Rotation between the two reads invalidates the estimated region.
        return Ok(None);
    }
    let text = response["value"]
        .as_str()
        .ok_or("Invalid Photos confirmation OCR response")?;
    let Some(point) = button(text) else {
        return Ok(None);
    };
    // Native cropped OCR already returns absolute screen coordinates.
    let [x, y, width, height] = region;
    if point.x < x as f64
        || point.x >= (x + width) as f64
        || point.y < y as f64
        || point.y >= (y + height) as f64
    {
        return Err("Photos confirmation button outside OCR region".into());
    }
    Ok(Some((point, response["frame"].clone())))
}
async fn recognition_languages(client: &PhoneHttpClient) -> Result<String, String> {
    let (status, response) = client
        .json("/api/device/ocr", &json!({"fields":["2","0"]}))
        .await?;
    if status != 200 {
        return Err(format!("Photos OCR languages rejected: HTTP {status}"));
    }
    let supported = response["value"]
        .as_str()
        .ok_or("Invalid OCR language list")?;
    let languages: Vec<_> = supported
        .split(";;")
        .filter(|language| !language.is_empty())
        .collect();
    if languages.is_empty() {
        return Err("No supported Photos OCR languages".into());
    }
    Ok(languages.join(",,"))
}

async fn observe(
    client: PhoneHttpClient,
    task: &str,
    progress: &tokio::sync::watch::Sender<&'static str>,
) -> Result<(), String> {
    let (status, caps) = client.json("/api/control/authorize", &json!({})).await?;
    if status != 200 || caps["device_tap"] != 1 {
        return Err("Phone does not support HTTP/2 Photos confirmation; confirm on the phone or update TrollVNC".into());
    }
    let languages = recognition_languages(&client).await?;
    for _ in 0..40 {
        if let Some((point, frame)) = recognize(&client, &languages).await? {
            // RV owns the delete task and cancels this observer on its terminal
            // result. The phone receives only an independent generic tap. Never replay it.
            progress.send_replace("Confirming deletion on iPhone…");
            let (status, reply) = client
                .json(
                    "/api/device/tap",
                    &json!({"x":point.x,"y":point.y,"frame":frame}),
                )
                .await?;
            if status != 200 || reply["ok"] != true {
                return Err(format!(
                    "Photos confirmation rejected: HTTP {status}, reason={}",
                    reply["error"].as_str().unwrap_or("unknown")
                ));
            }
            tracing::info!(
                task_id = task,
                "Photos confirmation tap sent through ZXTouch HTTP/2"
            );
            tokio::time::sleep(Duration::from_millis(600)).await;
            if recognize(&client, &languages).await?.is_some() {
                return Err("Photos prompt remains after HTTP/2 tap; no second tap sent".into());
            }
            progress.send_replace("Waiting for Photos deletion result…");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err("No matching Photos deletion prompt detected; manual confirmation remains available".into())
}
pub(crate) fn start(client: PhoneHttpClient, task: String) -> Confirmation {
    let (progress, mut receiver) = tokio::sync::watch::channel("Recognizing iPhone confirmation…");
    receiver.mark_changed();
    let worker = tokio::spawn(async move {
        let result =
            tokio::time::timeout(Duration::from_secs(35), observe(client, &task, &progress)).await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                progress.send_replace("Confirm deletion on iPhone; waiting for result…");
                tracing::warn!(task_id=%task,%error,"Photos automatic confirmation stopped")
            }
            Err(_) => {
                progress.send_replace("Confirm deletion on iPhone; waiting for result…");
                tracing::warn!(task_id=%task,"Photos confirmation deadline reached; no delete request replayed")
            }
        }
        // Keep the stage channel open until the authoritative FileTransfer result
        // drops this observer. No repeated notifications after the worker finishes.
        progress.closed().await;
    });
    Confirmation {
        task: worker,
        progress: receiver,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::{BodyExt, Full};
    use hyper::{
        Request, Response,
        body::{Bytes, Incoming},
        service::service_fn,
    };
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use std::sync::{Arc, Mutex};
    const PROMPT: &str = "Allow trollvncserver.unsigned to delete this photo?,,100,,100,,400,,40;;Don't Allow,,100,,500,,130,,30;;Delete,,350,,500,,100,,30";
    #[test]
    fn matches_only_the_expected_prompt_and_button_row() {
        assert_eq!(button(PROMPT), Some(ButtonPoint { x: 400., y: 515. }));
        for invalid in [
            PROMPT.replace("trollvncserver", "another-app"),
            PROMPT.replace("photo", "file"),
            PROMPT.replace("350,,500", "350,,250"),
            format!("{PROMPT};;Delete,,350,,500,,100,,30"),
            PROMPT.replace("100,,100,,400", "NaN,,100,,400"),
        ] {
            assert_eq!(button(&invalid), None, "{invalid}");
        }
        assert_eq!(
            button(
                "允许trollvncserver删除此照片？,,100,,100,,400,,40;;不允许,,100,,500,,130,,30;;删除,,350,,500,,100,,30"
            ),
            Some(ButtonPoint { x: 400., y: 515. })
        );
    }

    const FRENCH_PROMPT: &str = "Autoriser « trollvncser-,,30,,10,,190,,20;;ver.b0abb8ec.unsigned » à,,20,,30,,210,,20;;supprimer cette photo ?,,20,,50,,210,,20;;Refuser,,25,,350,,70,,20;;Supprimer,,145,,350,,90,,20";
    #[test]
    fn recognizes_localized_photos_deletion_with_split_requester() {
        assert_eq!(
            button(FRENCH_PROMPT),
            Some(ButtonPoint { x: 190., y: 360. })
        );
        for (prompt, deny, delete) in [
            (
                "Allow trollvncserver to delete this photo?",
                "Don’t Allow",
                "Delete",
            ),
            ("允許 trollvncserver 刪除此照片？", "不允許", "刪除"),
            (
                "trollvncserver dieses Foto löschen?",
                "Nicht erlauben",
                "Löschen",
            ),
            (
                "¿Permitir a trollvncserver eliminar esta foto?",
                "No permitir",
                "Eliminar",
            ),
            (
                "Consentire a trollvncserver di eliminare questa foto?",
                "Non consentire",
                "Elimina",
            ),
            (
                "Permitir que trollvncserver apague esta foto?",
                "Não Permitir",
                "Apagar",
            ),
        ] {
            let text = format!(
                "{prompt},,10,,10,,220,,50;;{deny},,10,,350,,90,,20;;{delete},,145,,350,,90,,20"
            );
            assert_eq!(
                button(&text),
                Some(ButtonPoint { x: 190., y: 360. }),
                "{text}"
            );
        }
        for text in [
            FRENCH_PROMPT.replace("photo", "fichier"),
            FRENCH_PROMPT.replace("trollvncser-", "other-"),
            FRENCH_PROMPT.replace("145,,350", "145,,5"),
            format!("{FRENCH_PROMPT};;Supprimer,,145,,350,,90,,20"),
        ] {
            assert_eq!(button(&text), None, "{text}");
        }
    }

    // Device OCR: the translucent English alert leaves shopping rows visible.
    const ENGLISH_SHOPPING_PROMPT: &str = "Allow \"trollvncserver.b0ab-,,250,,770,,668,,42;;b8ec. unsigned\" to delete this,,228,,833,,710,,56;;photo?,,502,,903,,167,,49;;This photo will be deleted from,,299,,965,,570,,48;;iCloud Photos on all your devices.,,274,,1018,,619,,42;;Don't Allow,,252,,1782,,264,,42;;Delete,,712,,1781,,154,,42;;›,,519,,1918,,16,,25;;RU PIU B# 111,,627,,1907,,185,,46;;Chanel,,407,,2156,,120,,31;;¥ 3911,,663,,2158,,106,,29;;¥ 3412,,813,,2158,,124,,29";

    #[test]
    fn recognizes_english_buttons_over_shopping_background() {
        for deny in ["Don't Allow", "Don’t Allow"] {
            assert_eq!(
                button(&ENGLISH_SHOPPING_PROMPT.replace("Don't Allow", deny)),
                Some(ButtonPoint { x: 789., y: 1802. }),
            );
        }
    }

    #[test]
    fn english_buttons_still_require_matching_requester_and_unique_row() {
        for text in [
            ENGLISH_SHOPPING_PROMPT.replace("trollvncserver", "otherapp"),
            ENGLISH_SHOPPING_PROMPT
                .replace("delete this", "access this")
                .replace("deleted from", "read from"),
            format!("{ENGLISH_SHOPPING_PROMPT};;Delete,,712,,1781,,154,,42"),
            format!(
                "{ENGLISH_SHOPPING_PROMPT};;Don't Allow,,252,,1982,,264,,42;;Delete,,712,,1981,,154,,42"
            ),
        ] {
            assert_eq!(button(&text), None, "{text}");
        }
    }

    #[test]
    fn recognizes_french_prompt_with_springboard_background() {
        let text = r#"09:25,,116,,57,,150,,40;;@,,940,,60,,56,,32;;y,,1016,,335,,28,,32;;Météo,,122,,431,,115,,30;;Référence,,353,,431,,188,,31;;Contacts,,640,,432,,157,,29;;Traduire,,912,,431,,149,,30;;Fichiers,,107,,724,,145,,32;;Raccourcis,,347,,724,,216,,27;;Utilitaires,,629,,724,,176,,27;;Sileo,,944,,726,,88,,30;;Autoriser « trollvncser-,,305,,817,,558,,45;;ver.b0abb8ec.unsigned » à,,245,,884,,662,,49;;E,,985,,863,,79,,61;;supprimer cette photo ?,,294,,948,,576,,56;;Troll$,,95,,1018,,93,,32;;HE A5,,984,,1015,,80,,38;;Shal,,108,,1313,,73,,30;;RR=,,985,,1309,,88,,37;;Refuser,,287,,1732,,192,,42;;Supprimer,,655,,1733,,266,,49;;Q Recherche,,473,,2080,,233,,31;;•J,,566,,2260,,531,,172"#;
        assert_eq!(button(text), Some(ButtonPoint { x: 788., y: 1757.5 }));
    }

    #[test]
    fn screenshot_geometry_is_relative_and_does_not_depend_on_button_labels() {
        // Vision revision 2 output from the user's French screenshot.
        let text = "Autoriser « trollvncser-,,33,,5,,157,,11;;ver.bOabb8ec.unsigned » à,,17,,23,,185,,13;;supprimer cette photo ?,,29,,41,,163,,15;;Refuser,,29,,260,,51,,14;;Supprimer,,131,,260,,73,,15";
        assert_eq!(button(text), Some(ButtonPoint { x: 167.5, y: 267.5 }));
        assert_eq!(
            button(&text.replace("Refuser", "Non").replace("Supprimer", "Oui")),
            button(text)
        );
        // Same dialog at twice the scale and a different screen offset.
        let shifted = text
            .split(";;")
            .map(|line| {
                let p: Vec<_> = line.split(",,").collect();
                let v: Vec<f64> = p[1..].iter().map(|n| n.parse().unwrap()).collect();
                format!(
                    "{},,{},,{},,{},,{}",
                    p[0],
                    v[0] * 2. + 80.,
                    v[1] * 2. + 120.,
                    v[2] * 2.,
                    v[3] * 2.
                )
            })
            .collect::<Vec<_>>()
            .join(";;");
        assert_eq!(button(&shifted), Some(ButtonPoint { x: 415., y: 655. }));
        assert_eq!(
            button(&text.replace("supprimer cette photo ?", "accéder à cette photo ?")),
            None
        );
    }

    #[test]
    fn real_prompt_ignores_background_app_labels() {
        let text = "09:26,,116,,57,,150,,40;;@,,940,,60,,56,,32;;y,,1016,,335,,28,,32;;Météo,,122,,431,,115,,30;;Référence,,353,,431,,188,,31;;Contacts,,640,,432,,157,,29;;Traduire,,912,,431,,149,,30;;Fichiers,,107,,724,,145,,32;;Raccourcis,,347,,724,,216,,27;;Utilitaires,,629,,724,,176,,27;;Sileo,,944,,726,,88,,30;;Autoriser « trollvncser-,,305,,817,,558,,45;;ver.b0abb8ec.unsigned » à,,245,,884,,662,,49;;E,,985,,863,,79,,61;;supprimer cette photo ?,,294,,948,,576,,56;;Troll$,,95,,1018,,93,,32;;HE A5,,984,,1015,,80,,38;;Shal,,108,,1313,,73,,30;;RR=,,985,,1309,,88,,37;;Refuser,,287,,1732,,192,,42;;Supprimer,,655,,1733,,266,,49;;Q Recherche,,473,,2080,,233,,31;;•J,,566,,2260,,531,,172";
        assert_eq!(button(text), Some(ButtonPoint { x: 788., y: 1757.5 }));
        assert_eq!(
            button(&text.replace(
                "Refuser,,287,,1732,,192,,42;;Supprimer,,655,,1733,,266,,49",
                ""
            )),
            None
        );
    }

    #[test]
    fn confirmation_region_scales_with_screen_dimensions() {
        for (width, height, expected) in [
            (1170, 2532, [175, 633, 819, 1266]),
            (750, 1334, [112, 333, 525, 667]),
            (2532, 1170, [379, 292, 1773, 585]),
        ] {
            for orientation in 0..=3 {
                assert_eq!(
                    confirmation_region(
                        &json!({"width":width,"height":height,"orientation":orientation})
                    )
                    .unwrap(),
                    expected
                );
            }
        }
        for invalid in [
            json!({}),
            json!({"width":0,"height":2532,"orientation":0}),
            json!({"width":1170,"height":-1,"orientation":0}),
            json!({"width":1170,"height":2532,"orientation":4}),
            json!({"width":1170,"height":2532}),
        ] {
            assert!(confirmation_region(&invalid).is_err());
        }
    }

    #[tokio::test]
    async fn confirmation_uses_http2_once_for_the_original_task_without_replaying_delete() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let received = calls.clone();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(
                    TokioIo::new(socket),
                    service_fn(move |request: Request<Incoming>| {
                        let calls = received.clone();
                        async move {
                            assert_eq!(request.version(), hyper::Version::HTTP_2);
                            assert_eq!(request.headers()["authorization"], "Bearer fixture");
                            let path = request.uri().path().to_owned();
                            let body: serde_json::Value = serde_json::from_slice(
                                &request.into_body().collect().await.unwrap().to_bytes(),
                            )
                            .unwrap();
                            calls.lock().unwrap().push((path.clone(), body.clone()));
                            let reply = match path.as_str() {
                                "/api/control/authorize" => json!({"device_tap":1}),
                                "/api/device/ocr" if body["fields"][0] == "2" => json!({"value":"en-US;;fr-FR;;zh-Hans"}),
                                "/api/device/ocr" => {
                                    assert_eq!(body["fields"][5], "en-US,,fr-FR,,zh-Hans");
                                    let region = body["fields"][1].as_str().unwrap();
                                    assert!(matches!(region, "0,,0,,1,,1" | "175,,633,,819,,1266"));
                                    json!({"value":if region == "0,,0,,1,,1" { "" } else { ENGLISH_SHOPPING_PROMPT },"frame":{"width":1170,"height":2532,"orientation":0}})
                                },
                                "/api/device/tap" => {
                                    assert_eq!(body, json!({"x":789.,"y":1802.,"frame":{"width":1170,"height":2532,"orientation":0}}));
                                    json!({"ok":true})
                                }
                                _ => panic!("unexpected request: {path}"),
                            };
                            Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                Bytes::from(reply.to_string()),
                            )))
                        }
                    }),
                )
                .await
                .unwrap();
        });
        let client = PhoneHttpClient::new("127.0.0.1", port, "fixture".into()).unwrap();
        let (progress, _) = tokio::sync::watch::channel("");
        let error = observe(client, "original-task", &progress)
            .await
            .unwrap_err();
        assert!(error.contains("no second tap"));
        let paths: Vec<_> = calls
            .lock()
            .unwrap()
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        assert_eq!(
            paths,
            [
                "/api/control/authorize",
                "/api/device/ocr",
                "/api/device/ocr",
                "/api/device/ocr",
                "/api/device/tap",
                "/api/device/ocr",
                "/api/device/ocr"
            ]
        );
        server.abort();
    }
}
