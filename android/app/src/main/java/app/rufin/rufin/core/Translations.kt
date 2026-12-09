package app.rufin.rufin.core

@Volatile
private var messages: Map<String, String> = emptyMap()

internal fun installTranslations(translations: Map<String, String>) {
    messages = translations
}

internal fun translate(message: String): String = messages[message] ?: message

/** Marks a message for the catalogs where it is written, as it is: what shows it translates it. */
internal fun msgid(message: String): String = message
