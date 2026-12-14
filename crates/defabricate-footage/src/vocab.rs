//! Controlled vocabularies: the closed set every label must belong to.
//!
//! Actions are what a robot would have to do; parts are what Defabricate's
//! detector already knows; tools are what appears on the bench. Narration in
//! English or Swahili is matched by keyword. Export refuses any class outside
//! these lists — a vocabulary that grows without control is how datasets rot.

pub const ACTIONS: [&str; 15] = [
    "remove_screw", "open_cover", "disconnect_connector", "remove_part",
    "clean", "inspect", "test", "desolder", "cut", "place", "sort_parts",
    "label_part", "record", "hand_over", "wait",
];

pub const PARTS: [&str; 30] = [
    "battery", "motherboard", "fan", "heatsink", "ram_module",
    "storage_module", "wireless_module", "rtc_battery", "display",
    "keyboard", "trackpad", "speaker", "camera_module", "port_board",
    "cooling_pipe", "ssd", "hdd", "cpu", "gpu", "chassis", "screw",
    "cable", "connector", "screen", "logic_board", "trackpad_cable",
    "antenna", "microphone", "battery_connector", "thermal_paste",
];

pub const TOOLS: [&str; 14] = [
    "screwdriver", "spudger", "tweezers", "pry_tool", "suction_cup",
    "heat_gun", "soldering_iron", "multimeter", "clamp", "gloves",
    "antistatic_wristband", "isopropyl", "brush", "pliers",
];

type Table = &'static [(&'static str, &'static str, f64)];

const ACTION_KEYWORDS: Table = &[
    ("remove screw", "remove_screw", 0.9), ("unscrew", "remove_screw", 0.9),
    ("screws", "remove_screw", 0.6), ("screw", "remove_screw", 0.6),
    ("skrutu", "remove_screw", 0.6),
    ("open", "open_cover", 0.7), ("lid", "open_cover", 0.8),
    ("cover", "open_cover", 0.7), ("fungua", "open_cover", 0.7),
    ("back panel", "open_cover", 0.85), ("rear case", "open_cover", 0.85),
    ("disconnect", "disconnect_connector", 0.9), ("unplug", "disconnect_connector", 0.85),
    ("unclip", "disconnect_connector", 0.8), ("connector", "disconnect_connector", 0.5),
    ("kifuo", "disconnect_connector", 0.5),
    ("take out", "remove_part", 0.8), ("remove", "remove_part", 0.6),
    ("ondoa", "remove_part", 0.7), ("tooa", "remove_part", 0.7),
    ("extract", "remove_part", 0.7), ("pull out", "remove_part", 0.8),
    ("clean", "clean", 0.9), ("safisha", "clean", 0.9), ("wipe", "clean", 0.7),
    ("dust", "clean", 0.6), ("alcohol", "clean", 0.5), ("isopropyl", "clean", 0.6),
    ("look", "inspect", 0.6), ("check", "inspect", 0.7), ("see", "inspect", 0.5),
    ("angalia", "inspect", 0.7), ("inspect", "inspect", 0.9), ("examine", "inspect", 0.8),
    ("test", "test", 0.9), ("power on", "test", 0.8), ("boot", "test", 0.8),
    ("jarabu", "test", 0.8), ("verify", "test", 0.8),
    ("solder", "desolder", 0.8), ("desolder", "desolder", 0.9), ("wick", "desolder", 0.7),
    ("cut", "cut", 0.8), ("katiza", "cut", 0.7),
    ("put", "place", 0.6), ("place", "place", 0.8), ("weka", "place", 0.7),
    ("set aside", "place", 0.7), ("lay", "place", 0.6),
    ("sort", "sort_parts", 0.8), ("organize", "sort_parts", 0.7), ("panga", "sort_parts", 0.7),
    ("label", "label_part", 0.7), ("mark", "label_part", 0.6),
    ("record", "record", 0.6), ("film", "record", 0.5),
];

const PART_KEYWORDS: Table = &[
    ("battery", "battery", 0.9), ("betri", "battery", 0.9), ("batri", "battery", 0.9),
    ("cell", "battery", 0.4),
    ("motherboard", "motherboard", 0.95), ("logic board", "motherboard", 0.95),
    ("mainboard", "motherboard", 0.9), ("board", "motherboard", 0.5), ("bodi", "motherboard", 0.6),
    ("fan", "fan", 0.9), ("fani", "fan", 0.8),
    ("heatsink", "heatsink", 0.95), ("heat sink", "heatsink", 0.95),
    ("heatpipe", "cooling_pipe", 0.9), ("cooling pipe", "cooling_pipe", 0.9),
    ("ram", "ram_module", 0.9), ("memory", "ram_module", 0.8), ("dimm", "ram_module", 0.8),
    ("kumbukumbu", "ram_module", 0.7),
    ("ssd", "ssd", 0.95), ("storage", "storage_module", 0.7),
    ("hard disk", "hdd", 0.7), ("hdd", "hdd", 0.9), ("disk", "hdd", 0.5),
    ("wifi", "wireless_module", 0.9), ("wireless", "wireless_module", 0.85),
    ("antenna", "antenna", 0.9), ("aeri", "antenna", 0.7),
    ("rtc", "rtc_battery", 0.9), ("cmos", "rtc_battery", 0.7),
    ("screen", "display", 0.8), ("display", "display", 0.9), ("monitor", "display", 0.6),
    ("scrini", "display", 0.8),
    ("keyboard", "keyboard", 0.9), ("kibalio", "keyboard", 0.8),
    ("trackpad", "trackpad", 0.9), ("touchpad", "trackpad", 0.9),
    ("speaker", "speaker", 0.9), ("spika", "speaker", 0.8), ("loudspeaker", "speaker", 0.9),
    ("camera", "camera_module", 0.8), ("webcam", "camera_module", 0.8),
    ("port", "port_board", 0.6), ("usb", "port_board", 0.5),
    ("cpu", "cpu", 0.9), ("processor", "cpu", 0.8),
    ("gpu", "gpu", 0.9), ("graphics", "gpu", 0.7),
    ("screw", "screw", 0.8), ("skrutu", "screw", 0.7),
    ("cable", "cable", 0.8), ("kebo", "cable", 0.7), ("wire", "cable", 0.6),
    ("connector", "connector", 0.7),
    ("thermal", "thermal_paste", 0.8), ("paste", "thermal_paste", 0.6),
];

const TOOL_KEYWORDS: Table = &[
    ("screwdriver", "screwdriver", 0.95), ("driver", "screwdriver", 0.6),
    ("bit", "screwdriver", 0.5), ("spanner", "screwdriver", 0.7),
    ("spudger", "spudger", 0.95), ("pry", "pry_tool", 0.8), ("prying", "pry_tool", 0.8),
    ("tweezer", "tweezers", 0.95),
    ("suction", "suction_cup", 0.9),
    ("heat gun", "heat_gun", 0.9), ("hot air", "heat_gun", 0.85),
    ("soldering", "soldering_iron", 0.9), ("iron", "soldering_iron", 0.5),
    ("multimeter", "multimeter", 0.95), ("meter", "multimeter", 0.5),
    ("clamp", "clamp", 0.8), ("vise", "clamp", 0.7),
    ("glove", "gloves", 0.8),
    ("wristband", "antistatic_wristband", 0.9), ("strap", "antistatic_wristband", 0.5),
    ("brush", "brush", 0.8), ("brashi", "brush", 0.7),
    ("pliers", "pliers", 0.9), ("plier", "pliers", 0.8), ("cutter", "pliers", 0.5),
];

/// Longest-keyword-first matching; returns (class, confidence) sorted by
/// confidence. One class appears at most once, with its best match.
pub fn match_table(text: &str, table: Table) -> Vec<(String, f64)> {
    let text = text.to_lowercase();
    let mut hits: Vec<(&str, f64)> = Vec::new();
    let mut kws: Vec<&(&str, &str, f64)> = table.iter().collect();
    kws.sort_by_key(|(kw, _, _)| std::cmp::Reverse(kw.len()));
    for (kw, cls, conf) in kws {
        if text.contains(*kw) {
            match hits.iter().position(|(c, _)| c == cls) {
                Some(i) => {
                    if *conf > hits[i].1 {
                        hits[i].1 = *conf;
                    }
                }
                None => hits.push((cls, *conf)),
            }
        }
    }
    hits.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    hits.into_iter().map(|(c, f)| (c.to_string(), f)).collect()
}

pub fn match_actions(text: &str) -> Vec<(String, f64)> { match_table(text, ACTION_KEYWORDS) }
pub fn match_parts(text: &str) -> Vec<(String, f64)> { match_table(text, PART_KEYWORDS) }
pub fn match_tools(text: &str) -> Vec<(String, f64)> { match_table(text, TOOL_KEYWORDS) }

pub fn is_valid(kind: &str, class: &str) -> bool {
    let list: &[&str] = match kind {
        "action" => &ACTIONS,
        "part" => &PARTS,
        "tool" => &TOOLS,
        _ => return false,
    };
    list.contains(&class)
}