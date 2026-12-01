// Integration test of RustCore against the real Rust core and a real msvd.
//
// Loads the native library (MSV_BRIDGE_LIB, default
// ../core/target/debug/libmsv_bridge.so: `cd core && cargo build -p msv-bridge`)
// and starts msvd (MSVD_BIN: `cd server && go build -o /tmp/msvd-core-test
// ./cmd/msvd`) with a throwaway CA like core/msv-core/tests/common (made with
// the openssl CLI here). Skipped unless MSVD_BIN is set:
//
//   MSVD_BIN=/tmp/msvd-core-test tool/flutter_test_musl.sh test/rust_core_integration_test.dart
//
// There is one core per process, so alice and bob take turns: each session
// opens the core on that user's data dir, works, and closes it again (which
// also exercises close/reopen). Their messages wait in msvd's inbox meanwhile.
@Tags(['native'])
library;

import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart' show ExternalLibrary;
import 'package:flutter_test/flutter_test.dart';
import 'package:msv/core/core_api.dart';
import 'package:msv/core/core_bootstrap.dart' show readCertificates;
import 'package:msv/core/rust_core.dart';

const _password = 'correct horse battery staple';

void main() {
  final msvdBin = Platform.environment['MSVD_BIN'];
  final libPath =
      Platform.environment['MSV_BRIDGE_LIB'] ?? '../core/target/debug/libmsv_bridge.so';
  final skip = msvdBin == null
      ? 'set MSVD_BIN to run against a real msvd'
      : !File(libPath).existsSync()
          ? '$libPath missing (cd core && cargo build -p msv-bridge)'
          : false;

  late Directory tmp;
  late _Msvd msvd;

  setUpAll(() async {
    if (skip != false) return;
    tmp = await Directory.systemTemp.createTemp('msv-rustcore-');
    msvd = await _Msvd.start(msvdBin!, tmp);
    await RustCore.ensureLoaded(library: ExternalLibrary.open(libPath));
  });

  tearDownAll(() async {
    if (skip != false) return;
    msvd.stop();
    await tmp.delete(recursive: true);
  });

  test('two accounts befriend each other and exchange a DM', () async {
    final alice = _User('alice', tmp);
    final bob = _User('bob', tmp);

    // alice registers.
    final a = await alice.session(msvd, (core, _) async {
      expect(await core.account(), isNull);
      final a = await core.register(
        serverUrl: msvd.url,
        inviteCode: await msvd.invite(),
        email: 'alice@example.com',
        password: _password,
        deviceKind: DeviceKind.desktop,
        deviceName: 'alice desktop',
      );
      expect((await core.account())!.accountId, a.accountId);
      return a;
    });

    // bob registers and asks alice to be his contact.
    final b = await bob.session(msvd, (core, _) async {
      final b = await core.register(
        serverUrl: msvd.url,
        inviteCode: await msvd.invite(),
        email: 'bob@example.com',
        password: _password,
        deviceKind: DeviceKind.phone,
        deviceName: 'bob phone',
      );
      await core.connect();
      await _waitFor('bob\'s contact request', () async {
        try {
          await core.requestContact('alice@example.com');
          return true;
        } on CoreError {
          return null; // not connected yet
        }
      });
      final c = await _waitFor('alice as an outgoing contact', () async =>
          (await core.contacts()).where((c) => c.accountId == a.accountId).firstOrNull);
      expect(c.state, ContactState.outgoing);
      expect(c.email, 'alice@example.com');
      return b;
    });
    // UUIDv7: alice registered first, so she has the lower ID and creates the DM.
    expect(_compare(a.accountId, b.accountId), lessThan(0));

    // alice accepts, the DM appears, she writes to bob.
    late ConversationId dm;
    await alice.session(msvd, (core, events) async {
      await core.connect();
      await _waitFor('bob\'s request at alice', () async {
        final cs = await core.contacts();
        return cs.any((c) => c.accountId == b.accountId && c.state == ContactState.incoming)
            ? true
            : null;
      });
      await core.respondContact(b.accountId, accept: true);
      dm = await _waitFor('alice\'s DM', () async {
        try {
          return await core.dmWith(b.accountId);
        } on CoreError {
          return null;
        }
      });
      final conv = (await core.conversations()).singleWhere((c) => c.id == dm);
      expect(conv.kind, ConversationKind.dm);
      expect(conv.peer, b.accountId);

      final id = await core.sendText(dm, const SendText(body: 'hello bob 👋', markdown: false));
      await _waitFor('alice\'s message accepted by msvd', () async {
        final m = (await core.messages(dm)).where((m) => m.id == id).single;
        return m.status == MessageStatus.queued ? null : m;
      });
      expect(events.whereType<ConnectionEvent>().map((e) => e.kind),
          contains(ConnectionKind.online));
      expect(events.whereType<MessageAdded>().any((e) => e.message.id == id), isTrue);
    });

    // bob joins the DM from the Welcome, reads alice's message and answers.
    await bob.session(msvd, (core, events) async {
      await core.connect();
      final got = await _waitFor('alice\'s message at bob', () async {
        try {
          final conv = await core.dmWith(a.accountId);
          final ms = await core.messages(conv);
          return ms.where((m) => m.sender == a.accountId && m.text != null).firstOrNull;
        } on CoreError {
          return null;
        }
      });
      expect(got.conv, dm);
      expect(got.text, 'hello bob 👋');
      expect(got.body, isA<TextBody>().having((t) => t.markdown, 'markdown', false));
      final contact = (await core.contacts()).single;
      expect(contact.accountId, a.accountId);
      expect(contact.state, ContactState.accepted);
      expect((await core.conversations()).singleWhere((c) => c.id == dm).peer, a.accountId);

      final id = await core.sendText(dm, const SendText(body: 'hi alice'));
      await _waitFor('bob\'s reply accepted by msvd', () async {
        final m = (await core.messages(dm)).where((m) => m.id == id).single;
        return m.status == MessageStatus.queued ? null : m;
      });
      await _waitFor('MessageAdded event at bob', () async =>
          events.whereType<MessageAdded>().any((e) => e.message.sender == a.accountId)
              ? true
              : null);
    });

    // alice sees the reply.
    await alice.session(msvd, (core, _) async {
      await core.connect();
      final reply = await _waitFor('bob\'s reply at alice', () async {
        final ms = await core.messages(dm);
        return ms.where((m) => m.sender == b.accountId).firstOrNull;
      });
      expect(reply.text, 'hi alice');
      expect(await core.busy(), isFalse);
      await core.setProfile(const ProfileInput(displayName: 'Alice', personalMessage: 'hi'));
      final me = await core.myProfile();
      expect(me.displayName, 'Alice');
      expect(me.personalMessage, 'hi');
      await core.setBusy(true);
      expect(await core.busy(), isTrue);

      // M3: "Note to self" is listed; edits keep their history; archived chats
      // are only in the filtered list.
      final note = await _waitFor('note to self', () async {
        try {
          return await core.noteToSelf();
        } on CoreError {
          return null; // this device joins the self group after connecting
        }
      });
      final listed = (await core.conversations()).singleWhere((c) => c.id == note);
      expect(listed.kind, ConversationKind.self);
      expect(listed.title, 'Note to self');
      final n = await core.sendText(note, const SendText(body: 'buy milk'));
      await core.edit(note, n, 'buy oat milk');
      final history = await core.editHistory(note, n);
      expect(history.map((e) => e.body), ['buy milk', 'buy oat milk']);
      expect(history.first.editedAt, lessThanOrEqualTo(history.last.editedAt));
      final edited = (await core.messages(note)).singleWhere((m) => m.id == n);
      expect(edited.edited, isTrue);
      expect(edited.text, 'buy oat milk');
      await core.setChatState(dm, const ChatState(archived: true));
      expect((await core.conversations()).any((c) => c.id == dm), isFalse);
      expect((await core.conversationsFiltered(includeArchived: true)).any((c) => c.id == dm),
          isTrue);
    });
  }, skip: skip, timeout: const Timeout(Duration(minutes: 5)));

  test('errors arrive as CoreError', () async {
    final carol = _User('carol', tmp);
    final core = await carol.open(msvd);
    await expectLater(
      core.messagesAround(Uuid.random()),
      throwsA(isA<CoreError>().having((e) => e.kind, 'kind', CoreErrorKind.invalidInput)),
    );
    await expectLater(
      core.connect(), // not registered
      throwsA(isA<CoreError>()),
    );
    await core.wipeLocalData(); // fine on an empty core too
    expect(await core.account(), isNull);
    await core.close();
    await expectLater(
      core.account(),
      throwsA(isA<CoreError>().having((e) => e.message, 'message', contains('not open'))),
    );
  }, skip: skip, timeout: const Timeout(Duration(minutes: 1)));
}

int _compare(Uuid a, Uuid b) {
  for (var i = 0; i < 16; i++) {
    final d = a.bytes[i] - b.bytes[i];
    if (d != 0) return d;
  }
  return 0;
}

Future<T> _waitFor<T extends Object>(String what, Future<T?> Function() f,
    {Duration timeout = const Duration(seconds: 45)}) async {
  final deadline = DateTime.now().add(timeout);
  while (true) {
    final v = await f();
    if (v != null) return v;
    if (DateTime.now().isAfter(deadline)) fail('timed out waiting for $what');
    await Future<void>.delayed(const Duration(milliseconds: 100));
  }
}

/// A user's data dir and database key; sessions open the process's core on it.
class _User {
  _User(this.name, Directory tmp)
      : dir = Directory('${tmp.path}/$name'),
        key = Uint8List.fromList(List.generate(32, (_) => Random.secure().nextInt(256)));

  final String name;
  final Directory dir;
  final Uint8List key;

  Future<RustCore> open(_Msvd msvd) => RustCore.open(
        dataDir: dir.path,
        dbKey: key,
        extraRootsDer: msvd.caDer,
        trustSystemRoots: false,
        maintenanceInterval: const Duration(milliseconds: 500),
        reconnectBase: const Duration(milliseconds: 100),
        reconnectMax: const Duration(seconds: 1),
      );

  Future<T> session<T>(_Msvd msvd, Future<T> Function(RustCore core, List<CoreEvent> events) body) async {
    final core = await open(msvd);
    final events = <CoreEvent>[];
    final sub = core.events().listen(events.add);
    try {
      return await body(core, events);
    } finally {
      await sub.cancel();
      await core.close();
    }
  }
}

/// msvd with a throwaway CA, data dir and port (as core/msv-core/tests/common).
class _Msvd {
  _Msvd._(this.bin, this.config, this.port, this.caDer, this.process);

  final String bin;
  final String config;
  final int port;
  final List<Uint8List> caDer;
  final Process process;

  String get url => 'wss://localhost:$port/v1/stream';

  static Future<_Msvd> start(String bin, Directory tmp) async {
    final d = '${tmp.path}/msvd';
    await Directory(d).create();
    Future<void> openssl(List<String> args) async {
      final r = await Process.run('openssl', args, workingDirectory: d);
      if (r.exitCode != 0) throw StateError('openssl ${args.first}: ${r.stderr}');
    }

    await openssl(['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-256',
      '-nodes', '-keyout', 'ca.key', '-out', 'ca.pem', '-days', '2', '-subj', '/CN=msv test CA',
      '-addext', 'basicConstraints=critical,CA:TRUE',
      '-addext', 'keyUsage=critical,keyCertSign,cRLSign']);
    await openssl(['req', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-256', '-nodes',
      '-keyout', 'key.pem', '-out', 'leaf.csr', '-subj', '/CN=localhost']);
    await File('$d/leaf.ext').writeAsString(
        'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n');
    await openssl(['x509', '-req', '-in', 'leaf.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key',
      '-CAcreateserial', '-out', 'cert.pem', '-days', '2', '-extfile', 'leaf.ext']);

    final s = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    final port = s.port;
    await s.close();
    final config = '$d/msvd.json';
    await File(config).writeAsString('{"listen": "127.0.0.1:$port", "data_dir": "$d/data", '
        '"tls": {"cert_file": "$d/cert.pem", "key_file": "$d/key.pem"}}');
    final log = File('$d/msvd.log').openWrite();
    final p = await Process.start(bin, ['serve', '-config', config]);
    p.stdout.drain<void>();
    p.stderr.pipe(log);
    final deadline = DateTime.now().add(const Duration(seconds: 20));
    while (true) {
      try {
        (await Socket.connect(InternetAddress.loopbackIPv4, port)).destroy();
        break;
      } on SocketException {
        if (DateTime.now().isAfter(deadline)) {
          p.kill();
          throw StateError('msvd did not start; see $d/msvd.log');
        }
        await Future<void>.delayed(const Duration(milliseconds: 50));
      }
    }
    return _Msvd._(bin, config, port, readCertificates('$d/ca.pem'), p);
  }

  Future<String> invite() async {
    final r = await Process.run(bin, ['invite', '-config', config]);
    if (r.exitCode != 0) throw StateError('msvd invite: ${r.stderr}');
    return (r.stdout as String).trim();
  }

  void stop() => process.kill(ProcessSignal.sigkill);
}
