//! Which region each Finnish municipality belongs to. FMI names a warning that
//! covers only part of a region by municipality number, not by region.
//!
//! Source: Statistics Finland, municipalities by region 2021-2027 (CC BY 4.0),
//! https://stat.fi/fi/luokitukset/corrmaps/kunta_1_20270101%23maakunta_1_20270101
//! The newest region is used, and 588 (Pertunmaa, merged in 2025) is kept.
//! Changes take effect on 1 January. A new number shows as "Incomplete" on the
//! key and by name in the plugin's log until it is added here. A municipality
//! that moves to another region (last in 2021) is not noticed, so compare the
//! list with the table then.

/// ISO 3166-2 region code, then the numbers of its municipalities.
pub const REGIONS: [(&str, &[u16]); 19] = [
    // Ahvenanmaa
    ("FI-01", &[
        35, 43, 60, 62, 65, 76, 170, 295, 318, 417, 438, 478, 736, 766,
        771, 941,
    ]),
    // Etelä-Karjala
    ("FI-02", &[
        153, 405, 416, 441, 580, 689, 700, 739, 831,
    ]),
    // Etelä-Pohjanmaa
    ("FI-03", &[
        5, 10, 52, 145, 151, 152, 218, 232, 233, 300, 301, 403, 408, 743,
        759, 846, 934, 989,
    ]),
    // Etelä-Savo
    ("FI-04", &[
        46, 97, 178, 213, 491, 507, 588, 593, 623, 681, 740, 768,
    ]),
    // Kainuu
    ("FI-05", &[
        105, 205, 290, 578, 620, 697, 765, 777,
    ]),
    // Kanta-Häme
    ("FI-06", &[
        61, 82, 86, 103, 109, 165, 169, 433, 694, 834, 981,
    ]),
    // Keski-Pohjanmaa
    ("FI-07", &[
        74, 217, 236, 272, 421, 584, 849, 924,
    ]),
    // Keski-Suomi
    ("FI-08", &[
        77, 172, 179, 182, 216, 226, 249, 256, 265, 275, 312, 410, 435, 495,
        500, 592, 601, 729, 850, 892, 931, 992,
    ]),
    // Kymenlaakso
    ("FI-09", &[
        75, 285, 286, 489, 624, 935,
    ]),
    // Lappi
    ("FI-10", &[
        47, 148, 240, 241, 261, 273, 320, 498, 583, 614, 683, 698, 732, 742,
        751, 758, 845, 851, 854, 890, 976,
    ]),
    // Pirkanmaa
    ("FI-11", &[
        20, 108, 143, 177, 211, 250, 291, 418, 508, 536, 562, 581, 604, 619,
        635, 702, 790, 837, 887, 908, 922, 936, 980,
    ]),
    // Pohjanmaa
    ("FI-12", &[
        231, 280, 287, 288, 399, 440, 475, 499, 545, 598, 599, 893, 905, 946,
    ]),
    // Pohjois-Karjala
    ("FI-13", &[
        90, 146, 167, 176, 260, 276, 309, 422, 426, 541, 607, 707, 848,
    ]),
    // Pohjois-Pohjanmaa
    ("FI-14", &[
        9, 69, 71, 72, 139, 208, 244, 305, 317, 425, 436, 483, 494, 535,
        563, 564, 615, 625, 626, 630, 678, 691, 746, 748, 785, 791, 832, 859,
        889, 977,
    ]),
    // Pohjois-Savo
    ("FI-15", &[
        140, 171, 204, 239, 263, 297, 402, 420, 595, 686, 687, 749, 762, 778,
        844, 857, 915, 921, 925,
    ]),
    // Päijät-Häme
    ("FI-16", &[
        16, 81, 98, 111, 142, 316, 398, 560, 576, 781,
    ]),
    // Satakunta
    ("FI-17", &[
        50, 51, 79, 102, 181, 214, 230, 271, 484, 531, 608, 609, 684, 747,
        783, 886,
    ]),
    // Uusimaa
    ("FI-18", &[
        18, 49, 78, 91, 92, 106, 149, 186, 224, 235, 245, 257, 407, 434,
        444, 504, 505, 543, 611, 616, 638, 710, 753, 755, 858, 927,
    ]),
    // Varsinais-Suomi
    ("FI-19", &[
        19, 202, 284, 304, 322, 400, 423, 430, 445, 480, 481, 503, 529, 538,
        561, 577, 631, 636, 680, 704, 734, 738, 761, 833, 853, 895, 918,
    ]),
];

/// The region of a municipality number such as "853" or "020".
pub fn region_of(number: &str) -> Option<&'static str> {
    let n: u16 = number.parse().ok()?;
    REGIONS.iter().find(|(_, list)| list.contains(&n)).map(|(region, _)| *region)
}

#[test]
fn list_is_complete() {
    let all: Vec<u16> = REGIONS.iter().flat_map(|(_, list)| list.iter().copied()).collect();
    let once: std::collections::HashSet<u16> = all.iter().copied().collect();
    // 308 municipalities in 2027, and Pertunmaa.
    assert_eq!((all.len(), once.len()), (309, 309));
    for (i, (region, _)) in REGIONS.iter().enumerate() {
        assert_eq!(*region, format!("FI-{:02}", i + 1));
    }
    // One from each region: Mariehamn, Lappeenranta, Seinäjoki, Mikkeli, Kajaani,
    // Hämeenlinna, Kokkola, Jyväskylä, Kouvola, Rovaniemi, Tampere, Vaasa,
    // Joensuu, Oulu, Kuopio, Lahti, Pori, Helsinki, Turku.
    let towns = [
        "478", "405", "743", "491", "205", "109", "272", "179", "286", "698", "837", "905", "167", "564", "297",
        "398", "609", "091", "853",
    ];
    for (i, town) in towns.iter().enumerate() {
        assert_eq!(region_of(town), Some(REGIONS[i].0), "{town}");
    }
    assert_eq!(region_of("20"), region_of("020"));
    for unknown in ["", "0", "999", "FI-19", "99999"] {
        assert_eq!(region_of(unknown), None, "{unknown}");
    }
}
