//! The launcher's Legal page (after ReVIved-MP's launcher 2.1 Legal page and LEGAL.md,
//! DerpyLeader; the wording is vimp's own).

/// (heading, text) in the order shown.
pub const NOTICES: &[(&str, &str)] = &[
    (
        "An unofficial fan project",
        "vimp is made by fans. It is not made, approved or supported by Rockstar Games, Take-Two Interactive, Microsoft or Xbox, and it is not connected to them in any way. Their names and games belong to them.",
    ),
    (
        "No game in here",
        "vimp contains no game files, no game code and no keys, and it will not tell you where to get any. It only runs with a copy of the game you have the right to use, on your own PC.",
    ),
    (
        "Private sessions only",
        "vimp connects players' games to each other and to vimp servers. It never connects the game to Rockstar or Xbox services, and nothing you do in a vimp session reaches them.",
    ),
    (
        "Licence and no warranty",
        "vimp is free under the vimp Licence: you may use, share and change it if you credit Geckomacabre, but nobody may sell vimp or any version of it. Servers may take money only in the ways the licence allows. Its source comes with it. It comes with no warranty of any kind: use it at your own risk, and keep backups of your saves.",
    ),
    (
        "Other people's work",
        "vimp runs on larp (GPL-3.0-or-later) with Script Hook VI, and the packs carry VI Menu. Several features follow findings published by the ReVIved-MP project (DerpyLeader, GPL-3.0); vimp's code for them is its own. Each project keeps its own licence and credits.",
    ),
    (
        "Your data",
        "Your settings, logs and saves stay on your PC. Servers you join see your name, your IP address and what your game sends while you play. Bug-report tools write files for you to look at and pass on; they send nothing by themselves.",
    ),
];

#[cfg(test)]
mod tests {
    #[test]
    fn notices_are_there_and_short_enough_to_read() {
        assert!(super::NOTICES.len() >= 5);
        for (h, t) in super::NOTICES {
            assert!(!h.is_empty() && t.len() < 400, "{h}");
        }
    }
}
