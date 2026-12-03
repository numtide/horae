//! Harvest names a person's zone the way Ruby on Rails does ("Berlin",
//! "Eastern Time (US & Canada)"); Horae stores IANA names. Most Rails names
//! are the city of their IANA zone; the others are listed here.

use chrono_tz::Tz;

/// Rails zone names that are not the city of their IANA zone.
const NAMED: &[(&str, &str)] = &[
    ("International Date Line West", "Etc/GMT+12"),
    ("Midway Island", "Pacific/Midway"),
    ("American Samoa", "Pacific/Pago_Pago"),
    ("Hawaii", "Pacific/Honolulu"),
    ("Alaska", "America/Juneau"),
    ("Pacific Time (US & Canada)", "America/Los_Angeles"),
    ("Mountain Time (US & Canada)", "America/Denver"),
    ("Arizona", "America/Phoenix"),
    ("Central Time (US & Canada)", "America/Chicago"),
    ("Saskatchewan", "America/Regina"),
    ("Guadalajara", "America/Mexico_City"),
    ("Central America", "America/Guatemala"),
    ("Eastern Time (US & Canada)", "America/New_York"),
    ("Indiana (East)", "America/Indiana/Indianapolis"),
    ("Quito", "America/Lima"),
    ("Atlantic Time (Canada)", "America/Halifax"),
    ("Georgetown", "America/Guyana"),
    ("Newfoundland", "America/St_Johns"),
    ("Brasilia", "America/Sao_Paulo"),
    ("Greenland", "America/Nuuk"),
    ("Mid-Atlantic", "Atlantic/South_Georgia"),
    ("Cape Verde Is.", "Atlantic/Cape_Verde"),
    ("Edinburgh", "Europe/London"),
    ("Bern", "Europe/Zurich"),
    ("West Central Africa", "Africa/Algiers"),
    ("Kyiv", "Europe/Kyiv"),
    ("Pretoria", "Africa/Johannesburg"),
    ("St. Petersburg", "Europe/Moscow"),
    ("Abu Dhabi", "Asia/Muscat"),
    ("Ekaterinburg", "Asia/Yekaterinburg"),
    ("Islamabad", "Asia/Karachi"),
    ("Chennai", "Asia/Kolkata"),
    ("Mumbai", "Asia/Kolkata"),
    ("New Delhi", "Asia/Kolkata"),
    ("Sri Jayawardenepura", "Asia/Colombo"),
    ("Astana", "Asia/Almaty"),
    ("Hanoi", "Asia/Bangkok"),
    ("Beijing", "Asia/Shanghai"),
    ("Osaka", "Asia/Tokyo"),
    ("Sapporo", "Asia/Tokyo"),
    ("Solomon Is.", "Pacific/Guadalcanal"),
    ("New Caledonia", "Pacific/Noumea"),
    ("Marshall Is.", "Pacific/Majuro"),
    ("Wellington", "Pacific/Auckland"),
    ("Nuku'alofa", "Pacific/Tongatapu"),
    ("Tokelau Is.", "Pacific/Fakaofo"),
    ("Chatham Is.", "Pacific/Chatham"),
    ("Samoa", "Pacific/Apia"),
];

/// The IANA zone of a Harvest zone name: an IANA name as is, a listed Rails
/// name, or the `Area/City` zone of the city it names.
pub fn iana(name: &str) -> Option<Tz> {
    let name = name.trim();
    if let Ok(zone) = name.parse() {
        return Some(zone);
    }
    if let Some((_, zone)) = NAMED.iter().find(|(rails, _)| *rails == name) {
        return zone.parse().ok();
    }
    let city = name.replace(' ', "_");
    chrono_tz::TZ_VARIANTS
        .iter()
        .find(|zone| zone.name().contains('/') && zone.name().rsplit('/').next() == Some(&city))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rails_names_map_to_iana_zones() {
        for (harvest, iana_name) in [
            ("UTC", "UTC"),
            ("Berlin", "Europe/Berlin"),
            ("Buenos Aires", "America/Argentina/Buenos_Aires"),
            ("Mountain Time (US & Canada)", "America/Denver"),
            ("Mumbai", "Asia/Kolkata"),
            ("Europe/Madrid", "Europe/Madrid"),
        ] {
            assert_eq!(iana(harvest).map(|zone| zone.name()), Some(iana_name));
        }
    }

    #[test]
    fn every_listed_rails_name_resolves() {
        for (rails, _) in NAMED {
            assert!(iana(rails).is_some(), "{rails}");
        }
    }

    #[test]
    fn an_unknown_name_has_no_zone() {
        assert_eq!(iana("Atlantis"), None);
    }
}
