use super::{
    localize_gui_runtime_message, localized_public_server_list_failed_message,
    localized_sorotte_uptodate_message,
};

#[test]
fn service_messages_use_selected_language() {
    assert_eq!(
        localized_sorotte_uptodate_message(Some("fr")),
        "Sorotte est a jour"
    );
    assert_eq!(
        localized_public_server_list_failed_message(Some("de")),
        "Die Liste der oeffentlichen Server konnte nicht geladen werden. Bitte besuchen Sie https://www.syncplay.pl/ in Ihrem Browser."
    );
}

#[test]
fn readiness_keeps_the_full_name_when_it_contains_the_status_separator() {
    let notice = "User readiness updated: A -> B -> ready.";
    assert_eq!(localize_gui_runtime_message(notice, Some("en")), notice);
    assert_eq!(
        localize_gui_runtime_message(notice, Some("fr")),
        "Etat de preparation de l'utilisateur mis a jour: A -> B -> pret."
    );
}

#[test]
fn controller_role_keeps_the_full_name_when_it_contains_the_status_separator() {
    let notice = "Controller status updated: A -> B -> controller.";
    assert_eq!(localize_gui_runtime_message(notice, Some("en")), notice);
    assert_eq!(
        localize_gui_runtime_message(notice, Some("de")),
        "Controller-Status aktualisiert: A -> B -> Controller."
    );
}

#[test]
fn localized_runtime_message_translates_public_server_and_update_strings() {
    assert_eq!(
        localize_gui_runtime_message("Public servers refreshed: 2 entries.", Some("fr"),),
        "Serveurs publics actualises: 2 elements."
    );
    assert_eq!(
        localize_gui_runtime_message("Sorotte is up to date.", Some("fr")),
        "Sorotte est a jour."
    );
    assert_eq!(
        localize_gui_runtime_message(
            "No public server refresh is currently in progress.",
            Some("fr"),
        ),
        "Aucune operation active pour \"public server refresh\"."
    );
}

#[test]
fn localized_runtime_message_preserves_english_wording_and_localizes_runtime_patterns() {
    assert_eq!(
        localize_gui_runtime_message(
            "No public server refresh is currently in progress.",
            Some("en"),
        ),
        "No public server refresh is currently in progress."
    );
    assert_eq!(
        localize_gui_runtime_message(
            "Requesting controller access for +room:ABCDEF123456.",
            Some("fr"),
        ),
        "Demande d'acces controleur pour +room:ABCDEF123456."
    );
    assert_eq!(
        localize_gui_runtime_message("Session reconnected.", Some("fr"),),
        "Session reconnectee."
    );
    assert_eq!(
        localize_gui_runtime_message(
            "Session state restore mismatch detected (2.500 seconds).",
            Some("fr"),
        ),
        "Ecart detecte lors de la restauration de l'etat de session (2.500 secondes)."
    );
}

#[test]
fn localized_runtime_message_translates_slowdown_and_restoration_osd_copy() {
    assert_eq!(
        localize_gui_runtime_message("Slowing playback to synchronize with the room.", Some("fr"),),
        "Ralentissement de la lecture pour synchroniser avec la salle."
    );
    assert_eq!(
        localize_gui_runtime_message("Restoring normal playback speed.", Some("fr"),),
        "Retour a la vitesse de lecture normale."
    );
    assert_eq!(
        localize_gui_runtime_message("Slowing playback to synchronize with the room", Some("xx"),),
        "Slowing playback to synchronize with the room"
    );
}
