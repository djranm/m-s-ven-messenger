import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:msv/core/core_api.dart';
import 'package:msv/core/core_bootstrap.dart';
import 'package:msv/core/fake_core.dart';

class _MemoryKeyStore implements KeyStore {
  final values = <String, Uint8List>{};
  bool broken = false;

  @override
  Future<Uint8List?> read(String name) async {
    if (broken) throw PlatformException(code: 'no-secret-service', message: 'not available');
    return values[name];
  }

  @override
  Future<void> write(String name, Uint8List value) async {
    if (broken) throw PlatformException(code: 'no-secret-service', message: 'not available');
    values[name] = value;
  }
}

void main() {
  late Directory dir;
  setUp(() async => dir = await Directory.systemTemp.createTemp('msv-bootstrap-'));
  tearDown(() => dir.delete(recursive: true));

  test('demo mode by flag or environment', () async {
    expect(demoRequested(['--demo'], {}), isTrue);
    expect(demoRequested([], {'MSV_DEMO': '1'}), isTrue);
    expect(demoRequested([], {}), isFalse);
    expect(await openCore(['--demo'], environment: {}), isA<FakeCore>());
  });

  test('database key is created once and then reused', () async {
    final store = _MemoryKeyStore();
    final key = await DatabaseKey(store).load(dir.path);
    expect(key, hasLength(32));
    expect(await DatabaseKey(store).load(dir.path), key);
  });

  test('a database without its key is an error, not a new key', () async {
    File('${dir.path}/msv.db').writeAsStringSync('x');
    await expectLater(
      DatabaseKey(_MemoryKeyStore()).load(dir.path),
      throwsA(isA<StartupFailure>().having((e) => e.title, 'title', contains('missing'))),
    );
  });

  test('no keystore: clear failure, nothing stored in plain text', () async {
    final store = _MemoryKeyStore()..broken = true;
    await expectLater(
      DatabaseKey(store).load(dir.path),
      throwsA(isA<StartupFailure>().having((e) => e.detail, 'detail', contains('plain text'))),
    );
    expect(dir.listSync(), isEmpty);
  });
}
