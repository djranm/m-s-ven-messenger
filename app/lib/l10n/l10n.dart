// Localisation helpers. Strings live in app_en.arb; AppLocalizations is
// generated from it by `flutter gen-l10n` (see l10n.yaml) and checked in.
import 'dart:ui' show PlatformDispatcher;

import 'package:flutter/widgets.dart';

import 'app_localizations.dart';

export 'app_localizations.dart';

extension L10nContext on BuildContext {
  AppLocalizations get l10n => AppLocalizations.of(this);
}

/// Strings for code outside the widget tree (system notifications, tray),
/// in the best supported match for the OS locale.
AppLocalizations platformL10n() => lookupAppLocalizations(basicLocaleListResolution(
    PlatformDispatcher.instance.locales, AppLocalizations.supportedLocales));

// Unicode scripts written right to left.
final _rtlScript = RegExp(
    r'[\p{Script=Hebrew}\p{Script=Arabic}\p{Script=Syriac}\p{Script=Thaana}'
    r'\p{Script=Nko}\p{Script=Samaritan}\p{Script=Mandaic}\p{Script=Adlam}'
    r'\p{Script=Hanifi_Rohingya}\p{Script=Yezidi}\p{Script=Old_Hungarian}'
    r'\p{Script=Imperial_Aramaic}\p{Script=Phoenician}\p{Script=Avestan}]',
    unicode: true);
final _letter = RegExp(r'\p{L}', unicode: true);

/// Direction of user content (messages, previews, names) from its first
/// strong character (Unicode bidi rules P2/P3), independent of the app
/// locale; [fallback] (default LTR) when there is no letter at all.
TextDirection contentDirection(String text, {TextDirection fallback = TextDirection.ltr}) {
  final m = _letter.firstMatch(text);
  if (m == null) return fallback;
  return _rtlScript.hasMatch(m[0]!) ? TextDirection.rtl : TextDirection.ltr;
}

/// [text] wrapped in Unicode isolates (FSI…PDI) when its direction differs
/// from [ambient], for user content embedded in a UI string ("Active — שלום")
/// so it keeps its own direction without reordering the text around it.
String isolateIfForeign(String text, TextDirection ambient) =>
    text.isEmpty || contentDirection(text, fallback: ambient) == ambient
        ? text
        : '\u2068$text\u2069';

/// Alignment for single-line content in lists (names, previews) whose
/// direction may differ from the UI's: it stays aligned with the layout
/// (left in a left-to-right UI) while [contentDirection] orders it.
TextAlign layoutStart(BuildContext context) =>
    Directionality.of(context) == TextDirection.ltr ? TextAlign.left : TextAlign.right;
