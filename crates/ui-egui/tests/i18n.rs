#[test]
fn t_pt_br() {
    crita_ui_egui::i18n::set_current(crita_ui_egui::i18n::lang_from_pref("pt-br"));
    assert_eq!(crita_ui_egui::i18n::t("Window"), "Janela");
    crita_ui_egui::i18n::set_current(crita_ui_egui::i18n::lang_from_pref("en"));
    assert_eq!(crita_ui_egui::i18n::t("Window"), "Window");

    // The picker lists every offered language with a catalog, named in itself.
    let names: Vec<String> = crita_ui_egui::i18n::languages()
        .into_iter()
        .map(|(_, n)| n)
        .collect();
    assert!(names.iter().any(|n| n == "Português (Brasil)"), "{names:?}");
    assert!(names.iter().any(|n| n == "English"), "{names:?}");
}
