//! The weapons a player can carry (32-bit hashes), read with HAS_PED_GOT_WEAPON for loadout sync.
//! Animal attack weapons left out.

/// Every weapon checked, by category (name in the comment).
pub const ALL: [u32; 83] = [
    // Handguns
    0x29EB_8AE0, // .50 Cal Pistol
    0xA0F6_D6A7, // Civilian Pistol
    0xB094_2FB7, // Civilian Revolver
    0x40C2_BFB8, // Compact Revolver
    0xA96D_4140, // Heavy Revolver
    0x796A_1F2A, // Long Revolver
    0x6390_0E61, // Magnum Revolver
    0x362C_337E, // Military Pistol
    0xB46F_4EFE, // Military Pistol (Burst)
    0x5875_B5DC, // Polymer Pistol
    0x58A6_DAA2, // Polymer Pistol (Auto)
    0x6370_1876, // Service Pistol
    0x9FCA_D864, // Tactical Pistol
    // SMGs
    0x78F7_8BAD, // Assault SMG
    0x42A2_194A, // Combat PDW SMG
    0x9B87_7501, // Compact SMG
    0xEDDA_1BF8, // Compact SMG (Short)
    0x5EA6_E528, // Heavy SMG
    0x817F_229B, // Machine SMG
    0x241C_85A2, // Micro SMG
    0x3B20_9582, // Tactical SMG
    // Shotguns
    0x8A47_693C, // Assault Shotgun
    0x6231_5124, // Auto Shotgun
    0xA4C5_1AAE, // Combat Shotgun
    0x6EE1_85AC, // Double Shotgun
    0xDD26_FA33, // Double Shotgun (Short)
    0xF238_661C, // Pump Action Shotgun
    0x73C0_E6BD, // Pump Action Shotgun (Short)
    0x2E40_179C, // Semi-Auto Shotgun
    0x218C_BD7D, // Semi-Auto Shotgun (Short)
    0x3A7F_4DE1, // Short-Barrel Shotgun
    0xF6A4_9C8C, // Short-Barrel Shotgun (Short)
    // Assault Rifles
    0x5DD5_E66D, // Assault Rifle
    0x01B4_2DD9, // Assault Rifle (Short)
    0xD20C_3144, // Battle Rifle
    0x1CDD_313E, // Bullpup Rifle
    0x298D_4E30, // Carbine Rifle
    0xB371_B958, // Special Rifle
    // Rifles
    0xE685_E32F, // Carbine Rifle
    0x7708_0F3E, // Hunting Rifle
    0xACBF_3E81, // Marksman Rifle
    0xCF33_9C0D, // Marksman Rifle (Advanced)
    0x5694_B416, // Sporting Rifle
    // Sniper Rifles
    0x13A8_DC79, // Country Sniper Rifle
    0xF6F0_83A9, // Heavy Sniper Rifle
    0x3DB0_3763, // Hunter Sniper Rifle
    0xC4E9_D4ED, // Hunter Sniper Rifle (Advanced)
    0x2F82_4957, // Service Sniper Rifle
    // Heavy
    0xD188_2243, // Combat MG
    0xF2FB_85F4, // GPMG
    // Launchers
    0x9A60_5B86, // Compact Grenade Launcher
    0x7F02_43FE, // E75W
    0x7115_D13A, // Grenade Launcher
    0x1FEF_3CBD, // RPG
    0x5DDF_8E20, // RPG (Homing)
    0x9C77_67FE, // Speargun
    // Throwables
    0x25EA_E03C, // Bomb
    0x82AC_E2D4, // Flashbang
    0xC24E_18BF, // Grenade
    0x517A_B3F0, // Molotov
    // Melee
    0x29E4_8687, // Bat
    0xA856_495A, // Bat (Metal)
    0xE957_8D10, // Brass Knuckles
    0xD39B_ACD9, // Crowbar
    0x673F_E88A, // Golf Club
    0xDFD9_E0BA, // Hammer
    0x6B99_2EEE, // Knife
    0x1F1A_340C, // Knife (Fillet)
    0x8D61_85FC, // Knife (Fixed Blade)
    0x3DEF_9F33, // Knife (Switchblade)
    0x3BB4_EDF6, // Lady Hammer
    0xED6E_6008, // Machete
    0xE107_D85A, // Pipe Wrench
    0x25DC_BACC, // Pool Cue
    0x44B3_E022, // Spade
    0xF575_FF13, // Switchblade
    // Tools
    0xA120_AF7B, // Binoculars (Hightech)
    0xA602_3444, // Camera
    0xD17E_2826, // Detector
    0xEBA4_BBDE, // Flashlight
    0xA2FB_1CAE, // Fuelcan
    // Special
    0xCCCA_787D, // Fishing Rod
    0xF591_E1D5, // Stun Gun
];

#[cfg(test)]
mod tests {
    #[test]
    fn no_repeats_or_zero() {
        let mut v = super::ALL.to_vec();
        v.sort_unstable();
        v.dedup();
        assert_eq!(v.len(), super::ALL.len());
        assert!(!v.contains(&0));
    }
}
