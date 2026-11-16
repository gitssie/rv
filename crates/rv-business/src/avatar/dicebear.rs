//! Random avatar candidates. No account identifiers or credentials go to DiceBear.
use super::{PreparedAvatar, prepare};
use rv_core::{StorePaths, workspace::AppId};
use std::time::{Duration, Instant};

const API_VERSION: &str = "10.x";
// These styles allow use without attribution on each uploaded profile image.
const STYLES: [&str; 4] = ["avataaars", "lorelei", "notionists", "open-peeps"];
const FEMALE_HEADS: [&str; 9] = [
    "bangs",
    "bangs2",
    "bun",
    "bun2",
    "buns",
    "long",
    "longAfro",
    "longBangs",
    "longCurly",
];
const MALE_HEADS: [&str; 9] = [
    "short1", "short2", "short3", "short4", "short5", "pomp", "flatTop", "shaved1", "shaved2",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AvatarGender {
    #[default]
    Random,
    Female,
    Male,
}

fn avatar_url(random: uuid::Uuid, gender: AvatarGender) -> String {
    let bytes = random.as_bytes();
    let style = if gender == AvatarGender::Random {
        STYLES[usize::from(bytes[0]) % STYLES.len()]
    } else {
        "open-peeps"
    };
    let background = format!(
        "{:02x}{:02x}{:02x}",
        128 + bytes[1] / 2,
        128 + bytes[2] / 2,
        128 + bytes[3] / 2
    );
    let mut url = reqwest::Url::parse(&format!(
        "https://api.dicebear.com/{API_VERSION}/{style}/png"
    ))
    .expect("fixed DiceBear URL");
    url.query_pairs_mut()
        .append_pair("seed", &random.to_string())
        .append_pair("size", "256")
        .append_pair("backgroundColor", &background)
        .append_pair("borderRadius", &(bytes[4] % 51).to_string());
    // DiceBear has no gender parameter. Use documented Open Peeps feature
    // presets for the selected appearance, leaving other features seeded.
    match gender {
        AvatarGender::Random => {}
        AvatarGender::Female => {
            url.query_pairs_mut()
                .append_pair(
                    "headVariant",
                    FEMALE_HEADS[usize::from(bytes[7]) % FEMALE_HEADS.len()],
                )
                .append_pair("headProbability", "100")
                .append_pair("facialHairProbability", "0");
        }
        AvatarGender::Male => {
            url.query_pairs_mut()
                .append_pair(
                    "headVariant",
                    MALE_HEADS[usize::from(bytes[7]) % MALE_HEADS.len()],
                )
                .append_pair("headProbability", "100")
                .append_pair("facialHairProbability", &(bytes[5] % 51).to_string());
        }
    }
    url.into()
}

/// Blocking image preparation, called on the existing UI background executor.
/// Each explicit generation gets a new seed; rendering does not regenerate it.
pub fn generate(
    paths: &StorePaths,
    id: &AppId,
    gender: AvatarGender,
) -> Result<PreparedAvatar, String> {
    let url = avatar_url(uuid::Uuid::new_v4(), gender);
    let image = crate::assets::fetch_for_app_until(
        paths,
        id,
        &url,
        Instant::now() + Duration::from_secs(45),
    )?;
    prepare(&image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_candidate_has_valid_random_options_and_a_reproducible_url() {
        for index in 0..4u8 {
            let mut bytes = [24u8; 16];
            bytes[0] = index;
            bytes[4] = 255;
            let seed = uuid::Uuid::from_bytes(bytes);
            let url = avatar_url(seed, AvatarGender::Random);
            assert_eq!(url, avatar_url(seed, AvatarGender::Random));
            let parsed = reqwest::Url::parse(&url).unwrap();
            assert_eq!(parsed.host_str(), Some("api.dicebear.com"));
            assert_eq!(
                parsed.path(),
                format!("/10.x/{}/png", STYLES[usize::from(index)])
            );
            let params: std::collections::HashMap<_, _> =
                parsed.query_pairs().into_owned().collect();
            assert_eq!(params.len(), 4);
            assert_eq!(params["seed"], seed.to_string());
            assert_eq!(params["size"], "256");
            assert_eq!(params["backgroundColor"].len(), 6);
            assert!(
                params["backgroundColor"]
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit())
            );
            assert!(params["borderRadius"].parse::<u8>().unwrap() <= 50);
        }
        assert_ne!(
            avatar_url(uuid::Uuid::from_bytes([0; 16]), AvatarGender::Random),
            avatar_url(uuid::Uuid::from_bytes([1; 16]), AvatarGender::Random)
        );
    }
    #[test]
    fn selected_gender_uses_real_feature_options_instead_of_an_ignored_gender_parameter() {
        let seed = uuid::Uuid::from_bytes([24; 16]);
        for gender in [AvatarGender::Female, AvatarGender::Male] {
            let parsed = reqwest::Url::parse(&avatar_url(seed, gender)).unwrap();
            assert_eq!(parsed.path(), "/10.x/open-peeps/png");
            let params: std::collections::HashMap<_, _> =
                parsed.query_pairs().into_owned().collect();
            assert!(!params.contains_key("gender"));
            assert!(!params.contains_key("tags"));
            assert_eq!(params["headProbability"], "100");
            // Percent-encoded comma lists are rejected by the public API.
            // Send one locally chosen variant so the real encoded URL is valid.
            assert!(!parsed.as_str().contains("%2C"));
            assert!(
                params["headVariant"]
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric())
            );
            assert!(if gender == AvatarGender::Female {
                FEMALE_HEADS.contains(&params["headVariant"].as_str())
            } else {
                MALE_HEADS.contains(&params["headVariant"].as_str())
            });
            assert_eq!(params["seed"], seed.to_string());
            if gender == AvatarGender::Female {
                assert_eq!(params["facialHairProbability"], "0");
                assert!(
                    params["headVariant"]
                        .split(',')
                        .all(|part| !part.starts_with("short"))
                );
            } else {
                assert!(
                    params["headVariant"]
                        .split(',')
                        .all(|part| !part.starts_with("long"))
                );
            }
        }
    }
}
