//! The game's own settings, which larp keeps in the pack's data dir (`saves::Layout`):
//! - `<data>\7952987A\settings.ini`: the picture options of larp's in-game menu (F10), under
//!   `[picture]` and `[untested]`;
//! - `menu_style.ini` beside it: options larp reads once, when it starts.
//!
//! play.ps1 clears every `LARP_*` variable before it starts larp, so these files are the
//! launcher's only way to set them. The Settings page shows each option with a plain label and a
//! one or two sentence description, and writes a change back in place: settings.ini keeps every
//! comment and line, only the changed key's line is rewritten (or added to its section).
//! larp's F10 menu writes the same files while the game runs, so the page only writes them while
//! the game is closed.
//!
//! The tables follow the keys and values of the larp build the packs ship; larp ignores keys and
//! values it does not know.
//!
//! VI-SP (github.com/elaaabozak/VI-SP) showed which of larp's settings to describe; the descriptions
//! here are vimp's own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::saves::{Layout, TITLE};

pub const SETTINGS_FILE: &str = "settings.ini";
pub const START_FILE: &str = "menu_style.ini";

/// A settings.ini section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Options whose effect larp knows.
    Picture,
    /// The game's own graphics options whose effect under larp is not checked.
    Untested,
}

impl Section {
    pub fn header(self) -> &'static str {
        match self {
            Self::Picture => "[picture]",
            Self::Untested => "[untested]",
        }
    }
}

/// One option of settings.ini. Not set (`default`) leaves the game's own value.
#[derive(Debug, Clone, Copy)]
pub struct Opt {
    pub key: &'static str,
    pub section: Section,
    pub label: &'static str,
    pub help: &'static str,
    /// The values larp takes, as written in the file.
    pub values: &'static [&'static str],
}

const SWITCH: &[&str] = &["off", "on"];
const QUALITY: &[&str] = &["low", "medium", "high", "ultra"];
const SCALE: &[&str] = &["0.25", "0.5", "0.75", "1", "1.5", "2", "4"];

const fn p(key: &'static str, label: &'static str, help: &'static str, values: &'static [&'static str]) -> Opt {
    Opt { key, section: Section::Picture, label, help, values }
}

const fn u(key: &'static str, label: &'static str, help: &'static str, values: &'static [&'static str]) -> Opt {
    Opt { key, section: Section::Untested, label, help, values }
}

/// settings.ini's options, in the file's order.
pub const OPTIONS: &[Opt] = &[
    p("resolution", "Resolution", "Size of the game's window and of the picture it draws. Higher is sharper but heavier on the graphics card.", &["3840x2160", "3440x1440", "2560x1440", "1920x1080", "1664x936", "1280x720"]),
    p("frame_rate", "Frame-rate cap", "Frames per second the game aims for. Pick one your PC can hold steadily: the game times its frames by it.", &["30", "40", "60"]),
    p("upscaler", "Upscaler", "Draws the game below your screen's resolution and scales it up with NVIDIA DLSS, AMD FSR (version 4 where the card supports it, otherwise 3.1) or DittoSR, which needs a dittosr folder next to larp.exe that the pack does not include. Off keeps the game's built-in scaling, drawn at two thirds of the output resolution.", &["off", "dlss", "fsr", "dittosr"]),
    p("upscaler_mode", "Upscaler quality", "Size the game renders at before DLSS, FSR or DittoSR upscales it. Native is the sharpest and heaviest, Quality and Balanced are good compromises, and the Performance modes give the most frames per second with a softer picture.", &["native", "ultra quality", "quality", "balanced", "performance", "ultra performance"]),
    p("upscaler_sharpening", "Upscaler sharpening", "How much the scaled-up picture is sharpened: by FSR with FSR, by NVIDIA Image Scaling with DLSS, and by DittoSR's own dittosr.ini with DittoSR. More shows finer detail but can put bright outlines on edges.", &["off", "0.1", "0.2", "0.3", "0.4", "0.5", "0.6", "0.7", "0.8", "0.9", "1"]),
    p("frame_generation", "Frame generation", "Adds generated pictures between the game's real frames (2x to 4x; FSR and DittoSR add one) for smoother motion, at a little more input delay. Needs DLSS, FSR or DittoSR as the upscaler.", &["off", "2x", "3x", "4x"]),
    p("frame_generator", "Frame generator", "What makes the extra frames: NVIDIA DLSS, AMD FSR, MVFG (larp's own, from the game's motion vectors, on any graphics card) or DittoSR (frame_gen=1 in its ini). Each works with each upscaler.", &["dlss", "fsr", "mvfg", "ditto"]),
    p("reflex", "NVIDIA Reflex", "Lowers the delay between your controls and the screen on NVIDIA cards. Boost also keeps the graphics card at its highest clock (more power used).", &["off", "on", "boost"]),
    p("texture_detail", "Texture detail", "Uses textures one or two steps below full detail, and each step leaves close-up textures about a quarter of the video memory they used. Pick it when the graphics card runs out of video memory and the game stutters or textures arrive late.", &["full", "1 level down", "2 levels down"]),
    p("exposure", "Brightness (exposure)", "Makes the whole finished picture darker (negative values) or brighter (positive values), in EV steps.", &["-2.0", "-1.5", "-1.0", "-0.75", "-0.5", "-0.25", "0.0", "+0.25", "+0.5", "+0.75", "+1.0", "+1.5", "+2.0"]),
    p("gamma", "Gamma", "Brightness of the dark and middle tones. The game's default is 15.", &["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30"]),
    p("vignette", "Vignette", "The game's shading of the screen's corners and edges, which deepens while aiming or at speed in a car; off takes it away, though an effect with a shading of its own still shows it. Only on game build 1.0.2.1.", SWITCH),
    p("motion_blur", "Motion blur", "Blurs fast movement for a cinematic look. Turn it off for a sharper picture in motion.", SWITCH),
    p("motion_blur_limit", "Motion blur length", "Longest blur trail allowed; lower gives shorter, subtler blur. The game's default is 16.", &["4", "8", "12", "16", "24", "32"]),
    p("motion_blur_scale", "Motion blur strength", "How strong the motion blur is. The game's default is 1.", &["0.25", "0.5", "0.75", "1", "1.5", "2"]),
    p("taa", "Temporal anti-aliasing", "Smooths jagged edges by blending several frames: 0 turns it off (sharper, jagged edges), 1 is the game's default. Leave it at default with DLSS, FSR or DittoSR, which do their own.", &["0", "1", "2"]),
    p("scaling_mode", "Render scale (no upscaler)", "Size the game renders at compared to the screen when no upscaler is chosen. Lower is faster but blurrier; DLSS, FSR and DittoSR use their own quality setting instead.", &["1/1", "1/2", "2/3", "3/4", "4/5", "5/6", "7/8", "9/10", "11/12", "14/15", "29/30"]),
    p("sync_interval", "Vertical sync interval", "Screen refreshes per game frame. It only sets the frame rate when the frame-rate cap is off.", &["1", "2", "3", "4"]),
    p("hud_placement", "Minimap placement", "Experimental: where the minimap sits on an ultrawide screen, centered as on a 16:9 screen or at the screen edges.", &["centered", "screen edges"]),
    p("hud_scale", "Minimap size", "Experimental: size of the minimap, anchored at the bottom left of the screen.", &["50%", "75%", "100%", "125%", "150%"]),
    p("first_person", "First-person view", "A first-person camera for walking and driving, which larp's F10 menu can also switch during play. Only on game build 1.0.2.1.", SWITCH),
    p("nvapi_cvv", "NVIDIA memory access (Resizable BAR)", "Lets the processor write straight into video memory on NVIDIA cards with Resizable BAR when Windows cannot do it itself (RTX 20 cards, or Windows 10 and Windows 11 before 24H2). Off unless you need it.", SWITCH),
    p("language", "larp menu language", "Language of larp's own F10 menu, performance overlay and advisor. The game's own language does not change.", &["en", "de", "fr", "pl", "tr", "zh-CN", "zh-TW", "es", "pt-BR"]),
    // The game's own options. larp's file lists four more (desired_fps, graphics_quality_preset,
    // texture_quality, sharpen_intensity) that larp itself marks as having no effect; they are
    // left out.
    u("directional_shadow_quality", "Sun shadow quality", "Sharpness and distance of the shadows cast by the sun. Higher looks better and is heavier.", QUALITY),
    u("global_illumination_quality", "Global illumination quality", "Quality of the light bouncing between surfaces (indirect lighting). Higher is more realistic and heavier.", QUALITY),
    u("lighting_quality", "Lighting quality", "Overall quality of the lights. Higher looks better and is heavier.", QUALITY),
    u("local_shadow_quality", "Light shadow quality", "Quality of the shadows cast by street lamps, headlights and other lights. Higher is sharper and heavier.", QUALITY),
    u("mirror_quality", "Mirror quality", "Detail of reflections in mirrors. Higher is sharper and heavier.", QUALITY),
    u("particle_quality", "Particle quality", "Detail of smoke, sparks, dust and explosions. Higher is richer and heavier.", QUALITY),
    u("reflection_quality", "Reflection quality", "Detail of reflections on cars, windows and wet ground. Higher is sharper and heavier.", QUALITY),
    u("subsurface_scatter_quality", "Skin rendering quality", "How light passes through skin and similar materials, for softer, more natural faces.", QUALITY),
    u("tessellation", "Tessellation", "Extra geometric detail on surfaces such as roads and rocks. Higher is more detailed and heavier.", QUALITY),
    u("volumetrics_quality", "Fog and light beam quality", "Quality of fog, haze and visible light beams. Higher is smoother and heavier.", QUALITY),
    u("water_quality", "Water quality", "Overall detail of the sea, lakes and pools. Higher is more detailed and heavier.", QUALITY),
    u("async_compute_enabled", "Asynchronous compute", "Lets the graphics card run some work in parallel. Turn it off if you see glitches or crashes.", SWITCH),
    u("alpha_transmission", "Light through leaves and cloth", "Quality of light shining through thin surfaces such as leaves, curtains and clothes.", QUALITY),
    u("bvh_quality", "Ray tracing detail", "Detail of the scene that ray tracing uses. Higher is more accurate and uses more graphics power and memory.", QUALITY),
    u("damage_models_enabled", "Damage models", "Visible damage on vehicles and objects (dents, broken parts).", SWITCH),
    u("decal_quality", "Decal quality", "Detail of marks drawn on surfaces: tyre tracks, bullet holes, dirt, graffiti.", QUALITY),
    u("decoration_resolution_shift", "Decoration texture resolution", "Lowers the resolution of small decoration textures: 0 is full detail, each step halves it and saves video memory.", &["0", "1", "2", "3"]),
    u("deepsurface_quality", "Deformable ground quality", "Detail of sand, mud and snow that keep footprints and tyre tracks. Higher is more detailed and heavier.", QUALITY),
    u("directional_screen_space_shadow_quality", "Small sun shadow detail", "Fine contact shadows from the sun on small details. Higher is more precise and a little heavier.", &["0", "1", "2", "3"]),
    u("fur_display_quality", "Fur quality", "Detail of animal fur. Higher is more detailed and heavier.", QUALITY),
    u("grass_lod", "Grass detail distance", "How far grass is drawn in full detail. Higher draws it further away and is heavier.", SCALE),
    u("hair_gpu_memory_budget", "Hair memory budget", "Video memory set aside for hair. Higher allows more detailed hair on more characters.", QUALITY),
    u("hair_simulation_quality", "Hair movement quality", "How realistically hair moves with wind and motion. Higher is more natural and uses more processing.", QUALITY),
    u("lod_scale", "Object detail distance", "How far objects keep their full detail. Higher looks better in the distance and is heavier.", SCALE),
    u("tex_lod_scale_global", "Texture detail distance (all)", "How far all textures stay sharp. Higher is sharper in the distance and uses more video memory.", SCALE),
    u("tex_lod_scale_mat_high", "Texture distance, detailed materials", "How far the most detailed materials keep sharp textures. Higher uses more video memory.", &["0.0625", "0.125", "0.1875", "0.25", "0.375", "0.5", "1"]),
    u("tex_lod_scale_mat_med", "Texture distance, medium materials", "How far medium-detail materials keep sharp textures. Higher uses more video memory.", &["0.125", "0.25", "0.375", "0.5", "0.75", "1", "2"]),
    u("tex_lod_scale_mat_low", "Texture distance, simple materials", "How far simple materials keep sharp textures. Higher uses more video memory.", SCALE),
    u("tex_lod_scale_buildings", "Texture distance, buildings", "How far buildings keep sharp textures. Higher uses more video memory.", SCALE),
    u("tex_lod_scale_objects", "Texture distance, objects", "How far objects keep sharp textures. Higher uses more video memory.", SCALE),
    u("tex_lod_scale_hd", "Texture distance, high-detail models", "How far high-detail models keep sharp textures. Higher uses more video memory.", SCALE),
    u("tex_lod_scale_orphan_hd", "Texture distance, standalone detailed models", "How far standalone high-detail models keep sharp textures. Higher uses more video memory.", SCALE),
    u("tex_lod_scale_lod", "Texture distance, distant models", "Texture sharpness of models far away. Higher uses more video memory.", &["0.5", "1", "1.5", "2", "3", "4", "8"]),
    u("tex_lod_scale_slod1", "Texture distance, far level 1", "Texture sharpness of far scenery, first level. Higher uses more video memory.", &["1", "2", "3", "4", "6", "8", "16"]),
    u("tex_lod_scale_slod2", "Texture distance, far level 2", "Texture sharpness of far scenery, second level. Higher uses more video memory.", &["2", "4", "6", "8", "12", "16", "32"]),
    u("tex_lod_scale_slod3", "Texture distance, far level 3", "Texture sharpness of far scenery, third level. Higher uses more video memory.", &["4", "8", "12", "16", "24", "32", "64"]),
    u("tex_lod_scale_slod4", "Texture distance, far level 4", "Texture sharpness of the farthest scenery. Higher uses more video memory.", &["8", "16", "24", "32", "48", "64", "128"]),
    u("small_cull_threshold", "Small object hiding", "Objects smaller than this on screen are not drawn. Higher hides more small objects and saves work.", &["0", "0.5", "1", "2", "4"]),
    u("max_tex_upgrades_per_frame", "Texture loading speed", "How many textures can get more detail each frame. Higher loads detail faster but can cause small stutters.", &["1", "2", "5", "10", "20", "40"]),
    u("texture_streaming_quality", "Texture streaming quality", "How eagerly detailed textures are loaded as you move. Higher looks sharper and uses more video memory.", QUALITY),
    u("lens_flares_screen_res_div_exponent", "Lens flare resolution", "Resolution of lens flares: 0 is full resolution, each step halves it.", &["0", "1", "2", "3", "4"]),
    u("ped_max_texture_quality", "Character texture quality", "Highest texture quality of people. Higher is more detailed and uses more video memory.", QUALITY),
    u("ped_prop_max_texture_quality", "Character accessory texture quality", "Highest texture quality of hats, glasses, bags and other accessories. Higher uses more video memory.", QUALITY),
    u("pom_quality", "Surface relief quality", "Fake depth on flat surfaces such as bricks and cobblestones (parallax occlusion). Higher is deeper and heavier.", QUALITY),
    u("rt_directional_shadows", "Ray-traced sun shadows", "Sun shadows computed with ray tracing: precise and soft, but heavy.", QUALITY),
    u("rt_local_shadows", "Ray-traced light shadows", "Shadows of lamps and headlights computed with ray tracing: more realistic, but heavy.", QUALITY),
    u("rt_lod_light_shadows", "Ray-traced distant light shadows", "Shadows that far-away lamps cast, traced with rays. Turning it off lightens the graphics card's load.", SWITCH),
    u("rt_dynamic_shadows", "Ray-traced moving shadows", "Shadows of things in motion, like people and cars, traced with rays. Turning it off lightens the graphics card's load.", SWITCH),
    u("shadow_alpha_shadow_quality", "See-through object shadows", "Quality of shadows cast by fences, foliage and other see-through objects. Higher is finer and heavier.", QUALITY),
    u("shadow_alpha_tinted_shadows", "Coloured glass shadows", "Coloured shadows behind tinted glass.", SWITCH),
    u("shadow_grass_shadows", "Grass shadows", "Quality of the shadows cast by grass. Higher is more detailed and heavier.", QUALITY),
    u("shadow_long_shadows", "Long shadows", "Longer shadows when the sun is low.", SWITCH),
    u("shadow_particle_shadows", "Particle shadows", "Shadows cast by smoke and other particles.", SWITCH),
    u("shadow_soft_shadows", "Soft shadows", "Softness of shadow edges. Higher gives smoother edges and is heavier.", QUALITY),
    u("ssro_sample_count", "Screen reflection and shading samples", "Samples for the reflections and ambient shading computed from the screen. Higher is cleaner and heavier.", &["1", "2", "4", "8"]),
    u("transfer_queues_enabled", "Transfer queues", "Lets the game copy data to the graphics card in parallel. Turn it off if you see glitches.", SWITCH),
    u("tree_quality", "Tree quality", "Detail of trees and palm trees. Higher is more detailed and heavier.", QUALITY),
    u("tree_tessellation_enabled", "Tree tessellation", "Extra geometric detail on trees.", SWITCH),
    u("imposter_quality", "Distant object quality", "Quality of the flat stand-ins drawn for far-away objects. Higher looks better in the distance.", QUALITY),
    u("vehicle_lod_bias", "Vehicle detail level", "Shifts vehicle detail: negative keeps vehicles detailed further away (heavier), positive simplifies them sooner (lighter).", &["-1", "-0.5", "0", "0.5", "1"]),
    u("vehicle_max_texture_quality", "Vehicle texture quality", "Highest texture quality of vehicles. Higher uses more video memory.", QUALITY),
    u("vehicle_hd_count", "Detailed vehicles at once", "How many vehicles can be in full detail at the same time. Higher uses more video memory.", &["0", "1", "2", "3", "4", "6", "8"]),
    u("volumetrics_lighting_quality", "Fog lighting quality", "How lights shine through fog and haze. Higher is smoother and heavier.", QUALITY),
    u("volumetrics_raymarch_resolution_unclamped", "Full-resolution fog", "Draws fog and light beams at full resolution: cleaner, but heavy.", SWITCH),
    u("water_lighting_quality", "Water lighting quality", "How light plays on and under the water. Higher is more realistic and heavier.", QUALITY),
    u("water_reflection_res_x", "Water reflection width", "Horizontal resolution of reflections on water. Higher is sharper and heavier.", &["256", "512", "1024", "2048"]),
    u("water_reflection_res_y", "Water reflection height", "Vertical resolution of reflections on water. Higher is sharper and heavier.", &["128", "256", "512", "1024"]),
    u("water_reflection_ssr", "Screen reflections on water", "Adds reflections of what is on screen to the water's surface.", SWITCH),
    u("water_simulation_quality", "Water simulation quality", "How realistically water moves and reacts to boats and swimmers. Higher is more natural and heavier.", QUALITY),
    u("water_surface_wave_sim_quality", "Wave quality", "Detail of the waves on the water's surface. Higher is more detailed and heavier.", QUALITY),
    u("water_tessellation_quality", "Water geometry detail", "Geometric detail of the water's surface. Higher is smoother and heavier.", QUALITY),
    u("weapon_max_texture_quality", "Weapon texture quality", "Highest texture quality of weapons. Higher uses more video memory.", QUALITY),
    u("world_height_shadow_quality", "Landscape shadow quality", "Quality of the large shadows cast by hills and terrain. Higher is finer and a little heavier.", &["0", "1", "2", "3"]),
    u("map_msaa", "Map anti-aliasing", "Smooths the edges on the map screen.", SWITCH),
    u("vrs_enabled", "Variable rate shading", "Spends less work where detail is hard to see. Faster, with a slight loss of detail.", SWITCH),
    u("timecycle_quality", "Time of day and weather quality", "Quality of the sky, time-of-day and weather effects. Higher is richer and a little heavier.", QUALITY),
    u("manual_mip_bias", "Texture sharpness bias", "Below 0 shows sharper textures (more video memory), above 0 blurrier ones (less).", &["-2", "-1", "-0.5", "0", "0.5", "1"]),
];

/// One option of menu_style.ini, read by larp once at its start. `values[0]` is larp's default:
/// choosing it takes the key out of the file, as larp's menu does.
#[derive(Debug, Clone, Copy)]
pub struct StartOpt {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    /// (as written, as shown).
    pub values: &'static [(&'static str, &'static str)],
}

pub const START_OPTIONS: &[StartOpt] = &[
    StartOpt {
        key: "display_mode",
        label: "Display mode",
        help: "Windowed, or borderless: a window without a frame over the whole screen. Alt+Enter in game switches it too, and larp remembers the last choice.",
        values: &[("windowed", "Windowed"), ("borderless", "Borderless")],
    },
    StartOpt {
        key: "perf_overlay",
        label: "Performance overlay",
        help: "larp's panel over the game with the frame rate, frame times and memory use.",
        values: &[("0", "Off"), ("1", "On")],
    },
    StartOpt {
        key: "prompts",
        label: "Button prompts",
        help: "The button icons shown in game. Automatic: key caps without a controller, PlayStation symbols with a DualSense or DualShock 4, else Xbox; Blank shows each button as a plain disc.",
        values: &[("auto", "Automatic"), ("xbox", "Xbox"), ("playstation", "PlayStation"), ("keys", "Keyboard keys"), ("blank", "Blank")],
    },
    StartOpt {
        key: "ds_triggers",
        label: "DualSense adaptive triggers",
        help: "Gives a PlayStation DualSense controller, on USB or Bluetooth, the game's trigger resistance and trigger vibration.",
        values: &[("0", "Off"), ("1", "On")],
    },
];

/// What an option left at `default` gives: larp's own choice for larp's options, else the game's.
pub fn default_text(key: &str) -> &'static str {
    match key {
        "upscaler" | "frame_generator" => "DLSS where the card has it, else FSR",
        "upscaler_mode" => "Performance",
        "upscaler_sharpening" | "frame_generation" | "nvapi_cvv" | "first_person" => "Off",
        "exposure" => "0.0",
        "hud_placement" => "Centered",
        "hud_scale" => "100%",
        "reflex" | "vignette" => "On",
        "texture_detail" => "Full",
        "language" => "Windows' language",
        _ => "the game's own",
    }
}

/// A value as shown in a list.
pub fn show(value: &str) -> String {
    let known = match value {
        "dlss" => "DLSS",
        "fsr" => "FSR",
        "dittosr" | "ditto" => "DittoSR",
        "mvfg" => "MVFG (larp's own)",
        "en" => "English",
        "de" => "German",
        "fr" => "French",
        "pl" => "Polish",
        "tr" => "Turkish",
        "zh-CN" => "Chinese (Simplified)",
        "zh-TW" => "Chinese (Traditional)",
        "es" => "Spanish",
        "pt-BR" => "Portuguese (Brazil)",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    let mut c = value.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

// ---------------------------------------------------------------------------------------------
// The files.

/// settings.ini of a pack: `<data>\7952987A\settings.ini`.
pub fn settings_path(pack: &Path) -> PathBuf {
    Layout::of(pack).data.join(TITLE).join(SETTINGS_FILE)
}

/// menu_style.ini, beside settings.ini.
pub fn start_path(pack: &Path) -> PathBuf {
    settings_path(pack).with_file_name(START_FILE)
}

/// A line's key and value, if it is a `key = value` line (larp's reading: `;` and `#` start a
/// comment, also after the value).
fn entry(line: &str) -> Option<(&str, &str)> {
    let t = line.trim().trim_start_matches('\u{feff}').trim();
    if t.is_empty() || t.starts_with([';', '#', '[']) {
        return None;
    }
    let (k, v) = t.split_once('=')?;
    Some((k.trim(), v.split([';', '#']).next().unwrap_or("").trim()))
}

/// settings.ini as its lines, so that a change rewrites one line and keeps every comment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IniFile {
    lines: Vec<String>,
    crlf: bool,
}

impl IniFile {
    pub fn parse(text: &str) -> Self {
        let text = text.trim_start_matches('\u{feff}');
        Self { lines: text.lines().map(str::to_owned).collect(), crlf: text.contains("\r\n") }
    }

    /// The key's value (its last line, as larp reads it); `None` when not there or `default`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.lines.iter().rev().find_map(|l| entry(l).filter(|(k, _)| *k == key).map(|(_, v)| v)).filter(|v| !v.is_empty() && *v != "default")
    }

    /// `key = value` (`None`: `default`) in place of the key's last line; a key not there goes
    /// after the last entry of its section, a section not there at the end.
    pub fn set(&mut self, key: &str, value: Option<&str>, section: Section) {
        let line = format!("{key} = {}", value.unwrap_or("default"));
        if let Some(i) = self.lines.iter().rposition(|l| entry(l).is_some_and(|(k, _)| k == key)) {
            self.lines[i] = line;
            return;
        }
        if value.is_none() {
            return;
        }
        match self.lines.iter().position(|l| l.trim() == section.header()) {
            Some(start) => {
                let end = self.lines[start + 1..].iter().position(|l| l.trim().starts_with('[')).map_or(self.lines.len(), |n| start + 1 + n);
                let after = (start + 1..end).rev().find(|&i| entry(&self.lines[i]).is_some()).unwrap_or(start);
                self.lines.insert(after + 1, line);
            }
            None => {
                if self.lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    self.lines.push(String::new());
                }
                self.lines.push(section.header().into());
                self.lines.push(line);
            }
        }
    }

    pub fn text(&self) -> String {
        let nl = if self.crlf { "\r\n" } else { "\n" };
        let mut t = self.lines.join(nl);
        t.push_str(nl);
        t
    }
}

/// menu_style.ini: `key = value` lines, sorted, as larp's menu writes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartFile(BTreeMap<String, String>);

impl StartFile {
    pub fn parse(text: &str) -> Self {
        Self(
            text.trim_start_matches('\u{feff}')
                .lines()
                .filter_map(|l| {
                    let (k, v) = l.split_once('=')?;
                    Some((k.trim().to_owned(), v.trim().to_owned()))
                })
                .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                .collect(),
        )
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    /// Other keys (larp's own, such as the menu's look) are kept.
    pub fn set(&mut self, key: &str, value: Option<&str>) {
        match value {
            Some(v) => self.0.insert(key.to_owned(), v.to_owned()),
            None => self.0.remove(key),
        };
    }

    pub fn text(&self) -> String {
        self.0.iter().map(|(k, v)| format!("{k} = {v}\n")).collect()
    }
}

/// Both files of a pack, as read from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSettings {
    pub path: PathBuf,
    pub ini: IniFile,
    pub start: StartFile,
}

impl GameSettings {
    /// A missing file reads as empty: every option at its default.
    pub fn load(pack: &Path) -> Self {
        let path = settings_path(pack);
        let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        Self { ini: IniFile::parse(&read(&path)), start: StartFile::parse(&read(&path.with_file_name(START_FILE))), path }
    }

    /// The option's value; `None`: the default.
    pub fn value(&self, o: &Opt) -> Option<&str> {
        self.ini.get(o.key)
    }

    /// The start option's value as written (its default when not set or unknown).
    pub fn start_value(&self, o: &StartOpt) -> &'static str {
        let v = self.start.get(o.key);
        o.values.iter().find(|(w, _)| Some(*w) == v).unwrap_or(&o.values[0]).0
    }

    /// Sets one option and writes settings.ini again: read anew first, so that only this key
    /// changes in what is on disk.
    pub fn set(&mut self, o: &Opt, value: Option<&str>) -> std::io::Result<()> {
        self.ini = IniFile::parse(&read(&self.path)?);
        self.ini.set(o.key, value, o.section);
        write(&self.path, &self.ini.text())
    }

    /// Sets one start option and writes menu_style.ini again (read anew first).
    pub fn set_start(&mut self, o: &StartOpt, value: &str) -> std::io::Result<()> {
        let path = self.path.with_file_name(START_FILE);
        self.start = StartFile::parse(&read(&path)?);
        self.start.set(o.key, (value != o.values[0].0).then_some(value));
        write(&path, &self.start.text())
    }

    /// Every option of `section` back to its default, in one write.
    pub fn reset(&mut self, section: Section) -> std::io::Result<()> {
        self.ini = IniFile::parse(&read(&self.path)?);
        for o in OPTIONS.iter().filter(|o| o.section == section) {
            self.ini.set(o.key, None, o.section);
        }
        write(&self.path, &self.ini.text())
    }
}

/// A file's text before a change: none yet reads as empty; any other error stops the change, so
/// that a file that cannot be read is never written over.
fn read(path: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        r => r,
    }
}

/// Through a new file put in place; the folder is made when the game never ran.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("ini.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

// ---------------------------------------------------------------------------------------------
// The launcher's own settings (vimp-launcher.ini): label and help of each one shown.

/// (key in vimp-launcher.ini, label, help).
pub const LAUNCHER: &[(&str, &str, &str)] = &[
    ("streamer_mode", "Streamer mode", "Hides every IP address, address code and room code: server pages, history, Direct connect and the search box show \"hidden\", and what you type there is masked. The game's online menu shows no address or code either."),
    ("name", "Your name", "The name other players see in multiplayer. Up to 32 characters; quotes and a leading - are taken out."),
    ("pack_dir", "Pack folder", "The folder with play.bat and play.ps1 that the game starts from. Empty: the launcher's own folder."),
    ("game_dir", "Game folder", "The folder with game_scarlett_master.exe, your own copy of the game. Empty: the folder play.bat remembered (game-dir.txt)."),
    ("console", "Console profile", "Which console the game thinks it runs on: Series X (the default, full detail) or Series S (1080p, lighter on the PC). Use Series S on weaker graphics cards."),
    ("keep_ram_gb", "Keep RAM (GB)", "At least this much of the game's memory stays in RAM so Windows does not page it out, which avoids stutters. Use 0 on a PC with 16 GB of RAM."),
    ("run_world", "Shared world", "This PC runs the shared pedestrians and traffic for players near it. Leave it off unless your PC is the strongest in the group: by default the other player's game runs them."),
    ("port", "Host port (UDP)", "The UDP port your server listens on when you host, and the port used when an address is typed without one. Players outside your network join by room code, or by your address when this port is forwarded on your router."),
    ("rendezvous", "Rendezvous service", "The service (host:port) behind room codes, hole punching and its public server list. Empty: the pack's vimp.ini's."),
    ("master_url", "Master list", "Where the Internet tab's servers come from. Empty: vimp's own list."),
    ("show_public", "Internet list", "Also show the rendezvous service's public server list beside the master list."),
    ("host_name", "Server name", "The name of your server in the browser. ^1 to ^9 colour what follows (^7 back to white)."),
    ("host_description", "Description", "One line about your server, shown on its page in the browser."),
    ("host_tags", "Tags", "Comma-separated words players can filter on, such as racing, freeroam, eu."),
    ("host_gametype", "Game mode", "What is played on your server, shown in the browser."),
    ("host_icon", "Icon", "An https address of a PNG image for your server in the browser."),
    ("host_banner", "Banner", "An https address of a wide PNG image for your server's page in the browser."),
    ("host_max_players", "Max players", "Most players at once on your server. 0: server.cfg's sv_maxclients."),
    ("host_password", "Password", "Players need it to join your server. Empty: anyone can join (server.cfg's sv_password otherwise)."),
    ("list_my_server", "List my server", "Puts your server on the Internet tab, where anyone can see its name and address. LAN players see it anyway."),
    ("host_license_key", "Listing key", "Needed to be on the Internet tab, like FiveM's sv_licenseKey; you get it from the master list's page. Keep it secret."),
];

/// A launcher setting's label and help.
pub fn launcher(key: &str) -> (&'static str, &'static str) {
    LAUNCHER.iter().find(|(k, ..)| *k == key).map_or(("", ""), |(_, l, h)| (*l, *h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sentences(s: &str) -> usize {
        s.split(". ").count()
    }

    #[test]
    fn every_option_has_a_label_a_short_help_and_distinct_values() {
        let mut keys: Vec<&str> = Vec::new();
        for o in OPTIONS {
            assert!(!keys.contains(&o.key), "{} twice", o.key);
            keys.push(o.key);
            assert!(!o.label.is_empty(), "{}", o.key);
            assert!(o.help.ends_with('.') && (1..=2).contains(&sentences(o.help)), "{}: {}", o.key, o.help);
            assert!(!o.values.is_empty() && !o.values.contains(&"default"), "{}", o.key);
            let mut seen: Vec<&str> = Vec::new();
            for v in o.values {
                assert!(!seen.contains(v), "{}: {v} twice", o.key);
                seen.push(v);
            }
        }
        for o in START_OPTIONS {
            assert!(o.help.ends_with('.') && (1..=2).contains(&sentences(o.help)), "{}", o.key);
            assert!(o.values.len() >= 2, "{}", o.key);
        }
        for (k, l, h) in LAUNCHER {
            assert!(!l.is_empty() && h.ends_with('.') && (1..=2).contains(&sentences(h)), "{k}: {h}");
        }
    }

    #[test]
    fn every_launcher_setting_shown_has_help() {
        // What vimp-launcher.ini keeps that the Settings page shows (the rest is the list's state,
        // tokens and the url scheme).
        let internal = ["url_scheme", "tab", "filters", "sort", "filter_tags", "update_token", "favourite", "recent"];
        let s = crate::settings::Settings { license_key: crate::update::Token::new("k"), host_password: crate::update::Token::new("p"), ..Default::default() };
        for line in s.to_text().lines() {
            let Some((k, _)) = line.split_once('=') else { continue };
            let k = k.trim();
            if !internal.contains(&k) {
                assert!(!launcher(k).1.is_empty(), "no help for {k}");
            }
        }
    }

    const SAMPLE: &str = "\u{feff}; The settings\r\n\r\n[picture]\r\n\r\n; Upscaler. What upscales.\r\nupscaler = default\r\nreflex = on ; mine\r\n\r\n[untested]\r\nlod_scale = 1.5\r\n";

    #[test]
    fn a_change_rewrites_one_line_and_keeps_the_rest() {
        let mut f = IniFile::parse(SAMPLE);
        assert_eq!(f.get("upscaler"), None, "default reads as not set");
        assert_eq!(f.get("reflex"), Some("on"), "an inline comment is not part of the value");
        assert_eq!(f.get("lod_scale"), Some("1.5"));
        f.set("upscaler", Some("dlss"), Section::Picture);
        f.set("reflex", None, Section::Picture);
        let t = f.text();
        assert!(t.contains("; Upscaler. What upscales.\r\nupscaler = dlss\r\n"), "{t:?}");
        assert!(t.contains("reflex = default\r\n"));
        assert!(t.starts_with("; The settings\r\n"), "comments kept (the byte order mark goes, as larp writes it)");
        assert_eq!(t.lines().count(), SAMPLE.lines().count(), "no line added or lost");
        assert_eq!(IniFile::parse(&t).get("upscaler"), Some("dlss"));
    }

    #[test]
    fn a_missing_key_goes_into_its_section() {
        let mut f = IniFile::parse(SAMPLE);
        f.set("exposure", Some("+0.5"), Section::Picture);
        f.set("vrs_enabled", Some("off"), Section::Untested);
        let t = f.text();
        let lines: Vec<&str> = t.lines().collect();
        let at = |s: &str| lines.iter().position(|l| *l == s).unwrap();
        assert_eq!(at("exposure = +0.5"), at("reflex = on ; mine") + 1, "after the section's last entry");
        assert!(at("exposure = +0.5") < at("[untested]"));
        assert_eq!(at("vrs_enabled = off"), at("lod_scale = 1.5") + 1);
        // A default for a key not there writes nothing.
        let before = f.clone();
        f.set("gamma", None, Section::Picture);
        assert_eq!(f, before);
    }

    #[test]
    fn a_new_file_gets_its_sections() {
        let mut f = IniFile::parse("");
        f.set("lod_scale", Some("2"), Section::Untested);
        f.set("frame_rate", Some("60"), Section::Picture);
        assert_eq!(f.text(), "[untested]\nlod_scale = 2\n\n[picture]\nframe_rate = 60\n");
        let back = IniFile::parse(&f.text());
        assert_eq!((back.get("lod_scale"), back.get("frame_rate")), (Some("2"), Some("60")));
    }

    #[test]
    fn a_value_not_in_the_list_is_kept_until_changed() {
        let f = IniFile::parse("[picture]\nframe_rate = 45\n");
        assert_eq!(f.get("frame_rate"), Some("45"));
        assert_eq!(f.text(), "[picture]\nframe_rate = 45\n");
    }

    #[test]
    fn start_file_keeps_larps_own_keys_and_drops_defaults() {
        let mut s = StartFile::parse("style = new\nconsole = series-s\n");
        s.set("display_mode", Some("borderless"));
        s.set("perf_overlay", Some("1"));
        s.set("perf_overlay", None);
        assert_eq!(s.text(), "console = series-s\ndisplay_mode = borderless\nstyle = new\n");
    }

    #[test]
    fn files_on_disk() {
        let dir = std::env::temp_dir().join(format!("vimp-game-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("home")).unwrap();
        assert_eq!(settings_path(&dir), dir.join("home").join("data").join(TITLE).join(SETTINGS_FILE));
        let mut g = GameSettings::load(&dir);
        assert!(OPTIONS.iter().all(|o| g.value(o).is_none()), "no file: every option at its default");
        let upscaler = OPTIONS.iter().find(|o| o.key == "upscaler").unwrap();
        g.set(upscaler, Some("fsr")).unwrap();
        // larp's F10 menu changed another line meanwhile: kept.
        let t = std::fs::read_to_string(&g.path).unwrap().replace("[picture]", "[picture]\nreflex = boost");
        std::fs::write(&g.path, t).unwrap();
        let fr = OPTIONS.iter().find(|o| o.key == "frame_rate").unwrap();
        g.set(fr, Some("40")).unwrap();
        let back = GameSettings::load(&dir);
        assert_eq!((back.ini.get("upscaler"), back.ini.get("reflex"), back.ini.get("frame_rate")), (Some("fsr"), Some("boost"), Some("40")));
        let dm = START_OPTIONS.iter().find(|o| o.key == "display_mode").unwrap();
        assert_eq!(g.start_value(dm), "windowed");
        g.set_start(dm, "borderless").unwrap();
        assert_eq!(GameSettings::load(&dir).start_value(dm), "borderless");
        g.set_start(dm, "windowed").unwrap();
        assert_eq!(std::fs::read_to_string(start_path(&dir)).unwrap(), "", "the default is taken out");
        g.reset(Section::Picture).unwrap();
        let back = GameSettings::load(&dir);
        assert_eq!((back.ini.get("upscaler"), back.ini.get("reflex")), (None, None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn defaults_name_larps_choice() {
        assert_eq!(default_text("upscaler"), "DLSS where the card has it, else FSR");
        assert_eq!(default_text("reflex"), "On");
        assert_eq!(default_text("lod_scale"), "the game's own");
        for o in OPTIONS.iter().filter(|o| o.section == Section::Untested) {
            assert_eq!(default_text(o.key), "the game's own", "{}", o.key);
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        let dir = std::env::temp_dir().join(format!("vimp-game-settings-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("home")).unwrap();
        let path = settings_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Not UTF-8 (a comment saved in another code page).
        let bytes = b"; R\xe9glages\n[picture]\nreflex = boost\n".to_vec();
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(start_path(&dir), b"style = \xff\n").unwrap();
        let mut g = GameSettings::load(&dir);
        let upscaler = OPTIONS.iter().find(|o| o.key == "upscaler").unwrap();
        assert!(g.set(upscaler, Some("fsr")).is_err());
        assert!(g.reset(Section::Picture).is_err());
        assert!(g.set_start(&START_OPTIONS[0], "borderless").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "left as it was");
        assert_eq!(std::fs::read(start_path(&dir)).unwrap(), b"style = \xff\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shown_values() {
        assert_eq!(show("dlss"), "DLSS");
        assert_eq!(show("ultra performance"), "Ultra performance");
        assert_eq!(show("pt-BR"), "Portuguese (Brazil)");
        assert_eq!(show("+0.5"), "+0.5");
    }
}
