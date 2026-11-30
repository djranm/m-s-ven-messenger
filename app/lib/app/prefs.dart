// Device-local UI preferences (not synced through the core).
import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';

import 'theme.dart';

abstract interface class PrefsStore {
  Future<Map<String, Object?>> load();
  Future<void> save(Map<String, Object?> data);
}

class MemoryPrefsStore implements PrefsStore {
  Map<String, Object?> data = {};
  @override
  Future<Map<String, Object?>> load() async => Map.of(data);
  @override
  Future<void> save(Map<String, Object?> data) async => this.data = Map.of(data);
}

/// JSON file in the app support directory.
class FilePrefsStore implements PrefsStore {
  Future<File> _file() async {
    final dir = await getApplicationSupportDirectory();
    return File('${dir.path}/ui_prefs.json');
  }

  @override
  Future<Map<String, Object?>> load() async {
    try {
      final f = await _file();
      if (!await f.exists()) return {};
      return (jsonDecode(await f.readAsString()) as Map).cast<String, Object?>();
    } catch (_) {
      return {};
    }
  }

  @override
  Future<void> save(Map<String, Object?> data) async {
    try {
      final f = await _file();
      await f.parent.create(recursive: true);
      await f.writeAsString(jsonEncode(data));
    } catch (_) {}
  }
}

class UiPrefs extends ChangeNotifier {
  UiPrefs(this._store);

  final PrefsStore _store;

  ThemeMode themeMode = ThemeMode.system;
  Skin skin = Skin.modern;

  /// Desktop: closing the window keeps running in the tray.
  bool closeToTray = true;

  /// Enter sends; Shift+Enter inserts a newline.
  bool enterSends = true;

  /// Render classic text emoticons such as :) as emoji.
  bool emoticons = true;

  Future<void> load() async {
    final m = await _store.load();
    themeMode = ThemeMode.values.asNameMap()[m['themeMode']] ?? themeMode;
    skin = Skin.values.asNameMap()[m['skin']] ?? skin;
    closeToTray = m['closeToTray'] as bool? ?? closeToTray;
    enterSends = m['enterSends'] as bool? ?? enterSends;
    emoticons = m['emoticons'] as bool? ?? emoticons;
    notifyListeners();
  }

  void update({
    ThemeMode? themeMode,
    Skin? skin,
    bool? closeToTray,
    bool? enterSends,
    bool? emoticons,
  }) {
    this.themeMode = themeMode ?? this.themeMode;
    this.skin = skin ?? this.skin;
    this.closeToTray = closeToTray ?? this.closeToTray;
    this.enterSends = enterSends ?? this.enterSends;
    this.emoticons = emoticons ?? this.emoticons;
    notifyListeners();
    _store.save({
      'themeMode': this.themeMode.name,
      'skin': this.skin.name,
      'closeToTray': this.closeToTray,
      'enterSends': this.enterSends,
      'emoticons': this.emoticons,
    });
  }
}
