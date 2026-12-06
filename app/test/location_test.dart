import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/app/app_controller.dart';
import 'package:msv/app/chat_controller.dart';
import 'package:msv/app/prefs.dart';
import 'package:msv/app/services.dart';
import 'package:msv/core/core_api.dart';
import 'package:msv/core/fake_core.dart';
import 'package:msv/features/chat/location.dart';
import 'package:msv/l10n/l10n.dart';

const _channel = MethodChannel('org.msven.msv/location');
const _codec = StandardMethodCodec();

List<MethodCall> _mockLocation(WidgetTester tester) {
  final calls = <MethodCall>[];
  tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(_channel, (
    call,
  ) {
    calls.add(call);
    return SynchronousFuture<Object?>(switch (call.method) {
      'requestPermission' || 'requestNotifications' => true,
      'getPoint' => {'latitude': 42.0, 'longitude': -71.0},
      'startLive' || 'stopLive' => null,
      _ => throw MissingPluginException(call.method),
    });
  });
  return calls;
}

Future<(FakeCore, ChatController)> _openDialog(
  WidgetTester tester,
  TargetPlatform platform, {
  FakeCore? fakeCore,
}) async {
  debugDefaultTargetPlatformOverride = platform;
  addTearDown(() => debugDefaultTargetPlatformOverride = null);
  final core = fakeCore ?? FakeCore(simulate: false);
  final prefs = UiPrefs(MemoryPrefsStore());
  final app = AppController(
    core: core,
    services: AppServices.silent(),
    prefs: prefs,
    trackIdle: false,
  );
  addTearDown(() {
    app.dispose();
    prefs.dispose();
    core.dispose();
  });
  await app.start();
  final chat = app.chat(core.samDm);
  await tester.pumpWidget(
    MaterialApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: Builder(
        builder: (context) => Scaffold(
          body: TextButton(
            onPressed: () => showLocationShareDialog(context, chat: chat),
            child: const Text('Open'),
          ),
        ),
      ),
    ),
  );
  await tester.tap(find.text('Open'));
  await tester.pumpAndSettle();
  return (core, chat);
}

Future<void> _tapDialogAction(WidgetTester tester, String label) async {
  final action = find.text(label);
  await tester.ensureVisible(action);
  await tester.pump();
  await tester.tap(action.hitTestable());
  await tester.pumpAndSettle();
}

Future<({String sessionId, int expiresAt})> _startLive(
  WidgetTester tester,
  List<MethodCall> calls,
) async {
  await _tapDialogAction(tester, 'Start live sharing');
  expect(calls.map((e) => e.method), [
    'requestPermission',
    'requestNotifications',
    'startLive',
  ]);
  expect(find.text('Stop sharing'), findsOneWidget);
  final args = calls.last.arguments as Map<Object?, Object?>;
  return (
    sessionId: args['sessionId'] as String,
    expiresAt: args['expiresAt'] as int,
  );
}

Future<List<LocationBody>> _locations(
  FakeCore core,
  ChatController chat,
) async =>
    (await core.messages(chat.id))
        .map((m) => m.body)
        .whereType<LocationBody>()
        .toList();

Future<void> _nativeEvent(
  WidgetTester tester,
  String method,
  Map<String, Object?> args,
) async {
  final messenger = tester.binding.defaultBinaryMessenger;
  final data = _codec.encodeMethodCall(MethodCall(method, args));
  final delivered = messenger.handlePlatformMessage(_channel.name, data, null);
  // Let the handler and its asynchronous core send finish in fake time, then
  // render any state changes. Decoding also surfaces errors from the handler.
  await tester.pump();
  final reply = await delivered;
  if (reply != null) _codec.decodeEnvelope(reply);
  await tester.pump();
}

// Simulate the connection dropping after the UI has accepted a fresh fix but
// before Rust can submit it. The UI must not retry or end the sharing session.
class _DropFirstLiveFix extends FakeCore {
  _DropFirstLiveFix() : super(simulate: false);

  final attempted = <double>[];

  @override
  Future<MessageId> sendLocation(
    ConversationId conv,
    double latitude,
    double longitude, {
    Uuid? sessionId,
    int? expiresAt,
  }) async {
    attempted.add(latitude);
    if (attempted.length == 1) {
      throw const CoreError(CoreErrorKind.network, 'Connection dropped');
    }
    return super.sendLocation(
      conv,
      latitude,
      longitude,
      sessionId: sessionId,
      expiresAt: expiresAt,
    );
  }
}

void main() {
  testWidgets('desktop validates and sends a manual point without Android', (
    tester,
  ) async {
    final (core, chat) = await _openDialog(tester, TargetPlatform.linux);
    expect(find.text('Use device location'), findsNothing);
    expect(find.text('Start live sharing'), findsNothing);
    final fields = find.byType(TextFormField);
    await tester.enterText(fields.at(0), '91');
    await tester.enterText(fields.at(1), '-71.0589');
    await tester.tap(find.text('Send point'));
    await tester.pumpAndSettle();
    expect(find.text('Enter a number from −90 to 90.'), findsOneWidget);
    expect(await _locations(core, chat), isEmpty);

    await tester.enterText(fields.at(0), '42.3601');
    await tester.tap(find.text('Send point'));
    await tester.pumpAndSettle();
    final body = (await _locations(core, chat)).single;
    expect(body.latitude, 42.3601);
    expect(body.longitude, -71.0589);
    expect(body.sessionId, isNull);
    expect(body.expiresAt, isNull);
  });

  testWidgets('Android one-shot location fills the fields but does not send', (
    tester,
  ) async {
    final calls = _mockLocation(tester);
    final (core, chat) = await _openDialog(tester, TargetPlatform.android);
    expect(calls, isEmpty);
    await _tapDialogAction(tester, 'Use device location');
    expect(calls.map((e) => e.method), ['requestPermission', 'getPoint']);
    expect(find.text('42.000000'), findsOneWidget);
    expect(find.text('-71.000000'), findsOneWidget);
    expect(await _locations(core, chat), isEmpty);
  });

  testWidgets(
    'Android live fixes share one deadline and stop rejects late fixes',
    (tester) async {
      final calls = _mockLocation(tester);
      final (core, chat) = await _openDialog(tester, TargetPlatform.android);
      final (:sessionId, :expiresAt) = await _startLive(tester, calls);
      expect(await _locations(core, chat), isEmpty);
      await _nativeEvent(tester, 'fix', {
        'sessionId': 'other',
        'latitude': 42.0,
        'longitude': -71.0,
      });
      expect(await _locations(core, chat), isEmpty);
      await _nativeEvent(tester, 'fix', {
        'sessionId': sessionId,
        'latitude': 42.0,
        'longitude': -71.0,
      });
      await _nativeEvent(tester, 'fix', {
        'sessionId': sessionId,
        'latitude': 43.0,
        'longitude': -72.0,
      });
      final locations = await _locations(core, chat);
      expect(locations.map((e) => e.latitude), containsAll([42.0, 43.0]));
      expect(locations.map((e) => e.sessionId?.hex).toSet(), {sessionId});
      expect(locations.map((e) => e.expiresAt).toSet(), {expiresAt});

      await core.disconnect();
      await tester.pump();
      expect(
        find.text('Offline. Updates pause until you reconnect.'),
        findsOneWidget,
      );
      await _nativeEvent(tester, 'fix', {
        'sessionId': sessionId,
        'latitude': 44.0,
        'longitude': -72.0,
      });
      expect(await _locations(core, chat), hasLength(2));
      await core.connect();
      await tester.pump();
      expect(await _locations(core, chat), hasLength(2));
      await _nativeEvent(tester, 'fix', {
        'sessionId': sessionId,
        'latitude': 45.0,
        'longitude': -72.0,
      });
      expect(
        (await _locations(core, chat)).map((e) => e.latitude),
        unorderedEquals([42.0, 43.0, 45.0]),
      );

      await _tapDialogAction(tester, 'Stop sharing');
      expect(calls.last.method, 'stopLive');
      await _nativeEvent(tester, 'fix', {
        'sessionId': sessionId,
        'latitude': 44.0,
        'longitude': -72.0,
      });
      expect(await _locations(core, chat), hasLength(3));
    },
  );

  testWidgets('a failed live fix is never retried, even after stopping', (
    tester,
  ) async {
    final core = _DropFirstLiveFix();
    final calls = _mockLocation(tester);
    final (_, chat) = await _openDialog(
      tester,
      TargetPlatform.android,
      fakeCore: core,
    );
    final (:sessionId, expiresAt: _) = await _startLive(tester, calls);
    Future<void> fix(double latitude) => _nativeEvent(tester, 'fix', {
      'sessionId': sessionId,
      'latitude': latitude,
      'longitude': -71.0,
    });
    await fix(41.0);
    expect(core.attempted, [41.0]);
    expect(find.text('Stop sharing'), findsOneWidget);
    expect(await _locations(core, chat), isEmpty);

    await fix(42.0);
    expect((await _locations(core, chat)).single.latitude, 42.0);
    await core.disconnect();
    await tester.pump();
    await _tapDialogAction(tester, 'Stop sharing');
    await core.connect();
    await tester.pump();
    await fix(43.0);
    expect(core.attempted, [41.0, 42.0]);
    expect((await _locations(core, chat)).single.latitude, 42.0);
  });

  testWidgets(
    'live receipt hides coordinates when the earlier local expiry elapses',
    (tester) async {
      final clock = tester.binding.clock;
      final now = clock.now().millisecondsSinceEpoch;
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: LocationMessage(
              body: LocationBody(
                42.0,
                -71.0,
                sessionId: Uuid.random(),
                expiresAt: now + 60000,
              ),
              color: Colors.black,
              messageExpiry: now + 1000,
              now: clock.now,
            ),
          ),
        ),
      );
      expect(find.text('Live location update'), findsOneWidget);
      expect(find.byType(SelectableText), findsOneWidget);
      await tester.pump(const Duration(milliseconds: 999));
      expect(find.byType(SelectableText), findsOneWidget);
      await tester.pump(const Duration(milliseconds: 1));
      expect(find.text('Live location ended'), findsOneWidget);
      expect(find.byType(SelectableText), findsNothing);
    },
  );
}
