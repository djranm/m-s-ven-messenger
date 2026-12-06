import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';

class SharedFile {
  const SharedFile({required this.path, required this.name, required this.mime});
  final String path;
  final String name;
  final String mime;
}

class IncomingShare {
  const IncomingShare({this.text, this.files = const []});
  final String? text;
  final List<SharedFile> files;
}

/// Bridges Android-only native capabilities (F137 share target, F172 just-in-time
/// permissions, F219/F227 UnifiedPush distributor & foreground service).
/// Safe no-op on desktop and in widget tests.
class AndroidBridge {
  AndroidBridge._();
  static final AndroidBridge instance = AndroidBridge._();

  static const _shareChannel = MethodChannel('org.msven.msv/share');
  static const _permChannel = MethodChannel('org.msven.msv/permissions');
  static const _pushChannel = MethodChannel('org.msven.msv/push');
  static const _storageChannel = MethodChannel('org.msven.msv/storage');

  final _shares = StreamController<IncomingShare>.broadcast();
  final _upRegister = StreamController<(String appId, String token)>.broadcast();
  final _upUnregister = StreamController<String>.broadcast();
  final _externalEndpoint = StreamController<String>.broadcast();
  final _externalWake = StreamController<void>.broadcast();
  bool _initialized = false;

  Stream<IncomingShare> get shares => _shares.stream;
  Stream<(String appId, String token)> get upRegistrations => _upRegister.stream;
  Stream<String> get upUnregistrations => _upUnregister.stream;
  Stream<String> get externalEndpoints => _externalEndpoint.stream;
  Stream<void> get externalWakes => _externalWake.stream;

  void init() {
    if (_initialized || !Platform.isAndroid) return;
    _initialized = true;
    _shareChannel.setMethodCallHandler((call) async {
      if (call.method == 'onShare') {
        final share = _parseShare(call.arguments);
        if (share != null) _shares.add(share);
      }
    });
    _pushChannel.setMethodCallHandler((call) async {
      final args = call.arguments;
      switch (call.method) {
        case 'upRegisterApp' when args is Map:
          final appId = args['appId'] as String?;
          final token = args['token'] as String?;
          if (appId != null && token != null) _upRegister.add((appId, token));
        case 'upUnregisterApp' when args is Map:
          final token = args['token'] as String?;
          if (token != null) _upUnregister.add(token);
        case 'externalEndpoint' when args is Map:
          final ep = args['endpoint'] as String?;
          if (ep != null) _externalEndpoint.add(ep);
        case 'externalWake':
          _externalWake.add(null);
      }
    });
  }

  Future<IncomingShare?> takePendingShare() async {
    if (!Platform.isAndroid) return null;
    try {
      final raw = await _shareChannel.invokeMethod<dynamic>('takePendingShare');
      return _parseShare(raw);
    } on MissingPluginException {
      return null;
    }
  }

  /// F172: request an Android permission only when the user invokes the feature.
  /// `permission` is one of `'camera'`, `'microphone'`, `'notifications'`.
  Future<bool> requestPermission(String permission) async {
    if (!Platform.isAndroid) return true;
    try {
      final ok = await _permChannel.invokeMethod<bool>('request', {'permission': permission});
      return ok ?? false;
    } on MissingPluginException {
      return true;
    }
  }

  Future<Directory> noBackupDirectory() async {
    final path = await _storageChannel.invokeMethod<String>('noBackupDirectory');
    if (path == null || path.isEmpty) {
      throw StateError('Android no-backup storage is unavailable');
    }
    return Directory(path);
  }

  Future<void> startBuiltInPushService() async {
    if (!Platform.isAndroid) return;
    try {
      await _pushChannel.invokeMethod<void>('startBuiltInService');
    } on MissingPluginException {
      // ignore in tests
    }
  }

  Future<void> stopBuiltInPushService() async {
    if (!Platform.isAndroid) return;
    try {
      await _pushChannel.invokeMethod<void>('stopBuiltInService');
    } on MissingPluginException {
      // ignore in tests
    }
  }

  Future<List<String>> listDistributors() async {
    if (!Platform.isAndroid) return const [];
    try {
      final list = await _pushChannel.invokeMethod<List<dynamic>>('listDistributors');
      return list?.whereType<String>().toList() ?? const [];
    } on MissingPluginException {
      return const [];
    }
  }

  Future<void> registerExternalDistributor(String packageName) async {
    if (!Platform.isAndroid) return;
    try {
      await _pushChannel.invokeMethod<void>('registerExternalDistributor', {
        'package': packageName,
        'token': 'msv-main',
      });
    } on MissingPluginException {
      // ignore
    }
  }

  Future<void> announceUpEndpoint(String token, String endpoint) async {
    if (!Platform.isAndroid) return;
    try {
      await _pushChannel.invokeMethod<void>('announceUpEndpoint', {
        'token': token,
        'endpoint': endpoint,
      });
    } on MissingPluginException {
      // ignore
    }
  }

  Future<void> deliverUpMessage(String token, Uint8List payload) async {
    if (!Platform.isAndroid) return;
    try {
      await _pushChannel.invokeMethod<void>('deliverUpMessage', {
        'token': token,
        'payload': payload,
      });
    } on MissingPluginException {
      // ignore
    }
  }

  IncomingShare? _parseShare(dynamic raw) {
    if (raw is! Map) return null;
    final text = raw['text'] as String?;
    final rawFiles = raw['files'];
    final files = <SharedFile>[];
    if (rawFiles is List) {
      for (final f in rawFiles) {
        if (f is Map && f['path'] is String) {
          files.add(SharedFile(
            path: f['path'] as String,
            name: (f['name'] as String?) ?? 'shared_file',
            mime: (f['mime'] as String?) ?? 'application/octet-stream',
          ));
        }
      }
    }
    if ((text == null || text.isEmpty) && files.isEmpty) return null;
    return IncomingShare(text: text, files: files);
  }
}
