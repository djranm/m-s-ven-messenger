// Chooses and opens the core at startup: the Rust core by default, FakeCore in
// demo mode (`--demo`, MSV_DEMO=1, or --dart-define=MSV_DEMO=true where the
// platform passes no arguments/environment, e.g. Android).
//
// The SQLCipher key is 32 random bytes kept in the OS keystore through
// flutter_secure_storage (Android Keystore, macOS Keychain, Windows DPAPI,
// libsecret on Linux). Without a keystore, startup fails with an explanation:
// the key is never stored in plain text.
//
// Development overrides (environment): MSV_DATA_DIR (core data directory),
// MSV_CA_CERT (PEM or DER file of an extra trusted CA for a self-hosted msvd).
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:path_provider/path_provider.dart';

import 'core_api.dart';
import 'fake_core.dart';
import 'rust_core.dart';

/// A startup problem to show to the user instead of the app.
class StartupFailure implements Exception {
  const StartupFailure(this.title, this.detail);
  final String title;
  final String detail;

  @override
  String toString() => '$title\n$detail';
}

bool demoRequested(List<String> args, Map<String, String> env) =>
    args.contains('--demo') ||
    const bool.fromEnvironment('MSV_DEMO') ||
    const ['1', 'true', 'yes'].contains(env['MSV_DEMO']?.toLowerCase());

/// Opens the core selected by [args]/the environment. Throws [StartupFailure].
Future<MsvCore> openCore(List<String> args, {Map<String, String>? environment}) async {
  final env = environment ?? Platform.environment;
  if (demoRequested(args, env)) return FakeCore();

  final dataDir = env['MSV_DATA_DIR'] ??
      '${(await getApplicationSupportDirectory()).path}${Platform.pathSeparator}core';
  final key = await DatabaseKey(SecureKeyStore()).load(dataDir);
  final roots = <Uint8List>[];
  final caFile = env['MSV_CA_CERT'];
  if (caFile != null && caFile.isNotEmpty) roots.addAll(readCertificates(caFile));

  try {
    await RustCore.ensureLoaded();
  } catch (e) {
    throw StartupFailure(
      "Couldn't load the msv core library",
      'The native library (msv_bridge) failed to load: $e\n\n'
          'Run with --demo to try the app without it.',
    );
  }
  try {
    return await RustCore.open(dataDir: dataDir, dbKey: key, extraRootsDer: roots);
  } on CoreError catch (e) {
    throw StartupFailure("Couldn't open your messages", '${e.message}\n\nData: $dataDir');
  }
}

/// Reads DER certificates from a PEM file (one or more blocks) or a DER file.
List<Uint8List> readCertificates(String path) {
  final bytes = File(path).readAsBytesSync();
  final text = latin1.decode(bytes);
  if (!text.contains('-----BEGIN')) return [bytes];
  final re = RegExp(r'-----BEGIN CERTIFICATE-----([^-]+)-----END CERTIFICATE-----');
  return [
    for (final m in re.allMatches(text))
      base64.decode(m.group(1)!.replaceAll(RegExp(r'\s'), '')),
  ];
}

/// [KeyStore] over flutter_secure_storage (values are base64 strings there).
class SecureKeyStore implements KeyStore {
  SecureKeyStore([FlutterSecureStorage? storage])
      : _storage = storage ??
            const FlutterSecureStorage(
              // Never wipe the stored key on a decryption error: the database
              // would become unreadable. Fail loudly instead.
              aOptions: AndroidOptions(resetOnError: false),
              lOptions: LinuxOptions(),
              mOptions: MacOsOptions(accessibility: KeychainAccessibility.first_unlock_this_device),
            );

  final FlutterSecureStorage _storage;

  @override
  Future<Uint8List?> read(String name) async {
    final v = await _storage.read(key: name);
    return v == null ? null : base64.decode(v);
  }

  @override
  Future<void> write(String name, Uint8List value) =>
      _storage.write(key: name, value: base64.encode(value));
}

/// The 32-byte database key: loaded from [store], created on first run.
class DatabaseKey {
  DatabaseKey(this.store, {this.name = 'msv.database_key.v1'});

  final KeyStore store;
  final String name;

  static const _noKeystore = 'msv keeps the key of its encrypted database in the '
      "system keystore and won't store it in plain text. ";

  Future<Uint8List> load(String dataDir) async {
    Uint8List? key;
    try {
      key = await store.read(name);
    } on PlatformException catch (e) {
      throw StartupFailure('No system keystore available', '$_noKeystore${_hint()}\n\n'
          'Details: ${e.message ?? e.code}');
    } on FormatException {
      throw StartupFailure('The database key is damaged',
          'The keystore entry "$name" is not a valid key.');
    }
    if (key != null) {
      if (key.length != 32) {
        throw StartupFailure('The database key is damaged',
            'The keystore entry "$name" has ${key.length} bytes instead of 32.');
      }
      return key;
    }
    if (File('$dataDir${Platform.pathSeparator}msv.db').existsSync()) {
      throw StartupFailure(
        'The database key is missing',
        'There is a database in $dataDir, but its key is not in the system '
            'keystore any more, so it cannot be opened. Restore the keystore, or '
            'move the folder away to start over.',
      );
    }
    final rng = Random.secure();
    key = Uint8List.fromList(List.generate(32, (_) => rng.nextInt(256)));
    try {
      await store.write(name, key);
      final check = await store.read(name);
      if (check == null || !listEquals(check, key)) {
        throw PlatformException(code: 'verify', message: 'the key did not read back');
      }
    } on PlatformException catch (e) {
      throw StartupFailure("Couldn't store the database key", '$_noKeystore${_hint()}\n\n'
          'Details: ${e.message ?? e.code}');
    }
    return key;
  }

  static String _hint() {
    if (kIsWeb) return '';
    if (Platform.isLinux) {
      return 'Start a Secret Service provider (GNOME Keyring or KWallet) and '
          'unlock it, or run with --demo.';
    }
    return 'Run with --demo to try the app without it.';
  }
}
