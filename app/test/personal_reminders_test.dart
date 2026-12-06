import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:msv/core/core_api.dart';
import 'package:msv/features/chat/personal_reminders.dart';

void main() {
  final account = (accountId: Uuid.random(), deviceId: Uuid.random());
  final otherAccount = (accountId: Uuid.random(), deviceId: account.deviceId);
  final otherDevice = (accountId: account.accountId, deviceId: Uuid.random());
  final conv = Uuid.random();
  final first = (conv: conv, messageId: Uuid.random());
  final second = (conv: conv, messageId: Uuid.random());
  final now = DateTime.utc(2026, 12, 6);

  test(
    'file store persists only IDs and due timestamps per account and device',
    () async {
      final dir = await Directory.systemTemp.createTemp('msv-reminders-test');
      addTearDown(() => dir.delete(recursive: true));
      final store = FilePersonalReminderStore(directory: () async => dir);
      await store.save(account, {first: now});
      final file = await dir.list().single as File;
      expect(jsonDecode(await file.readAsString()), [
        [first.conv.hex, first.messageId.hex, now.millisecondsSinceEpoch],
      ]);
      final reopened = FilePersonalReminderStore(directory: () async => dir);
      expect(await reopened.load(account), {first: now});
      expect(await reopened.load(otherAccount), isEmpty);
      expect(await reopened.load(otherDevice), isEmpty);
      await reopened.save(account, {second: now});
      expect(await store.load(account), {second: now});
      await reopened.save(account, {});
      expect(await dir.list().toList(), isEmpty);
    },
  );

  testWidgets(
    'timer delivers once; snooze replaces the deadline and cancel removes it',
    (tester) async {
      final store = MemoryPersonalReminderStore();
      final shown = <ReminderTarget>[];
      final clock = tester.binding.clock;
      final reminders = PersonalReminders(
        store: store,
        isAvailable: (_) async => true,
        onDue: shown.addAll,
        now: clock.now,
      );
      try {
        reminders.setScope(account);
        await reminders.update(
          account,
          first,
          clock.now().add(const Duration(seconds: 10)),
        );
        await reminders.update(
          account,
          second,
          clock.now().add(const Duration(seconds: 10)),
        );
        await reminders.update(
          account,
          first,
          clock.now().add(const Duration(seconds: 20)),
        );
        await reminders.update(account, second, null);
        await tester.pump(const Duration(seconds: 10));
        expect(shown, isEmpty);
        await tester.pump(const Duration(seconds: 10));
        expect(shown, [first]);
        expect(await store.load(account), isEmpty);
        await reminders.sweep();
        expect(shown, [first]);
      } finally {
        reminders.dispose();
      }
    },
  );

  test('restart sweeps missed reminders for this account and drops missing messages', () async {
    final store = MemoryPersonalReminderStore();
    final shown = <ReminderTarget>[];
    final reminders = PersonalReminders(
      store: store,
      isAvailable: (target) async => target != second,
      onDue: shown.addAll,
      now: () => now,
    );
    addTearDown(reminders.dispose);
    final past = now.subtract(const Duration(hours: 1));
    await store.save(account, {first: past, second: past});
    await store.save(otherAccount, {first: past});
    reminders.setScope(account);
    await reminders.sweep();
    expect(shown, [first]);
    expect(await store.load(account), isEmpty);
    expect(await store.load(otherAccount), {first: past});
    await reminders.clearScope(otherAccount);
    expect(await store.load(otherAccount), isEmpty);
  });

  test(
    'scope changes invalidate in-flight due checks and stale edits',
    () async {
      final store = MemoryPersonalReminderStore();
      final shown = <ReminderTarget>[];
      final started = Completer<void>();
      final available = Completer<bool>();
      final reminders = PersonalReminders(
        store: store,
        isAvailable: (_) {
          started.complete();
          return available.future;
        },
        onDue: shown.addAll,
        now: () => now,
      );
      addTearDown(reminders.dispose);
      await store.save(account, {first: now});
      reminders.setScope(account);
      await started.future;
      final staleEdit = expectLater(
        reminders.update(account, first, null),
        throwsStateError,
      );
      reminders.setScope(otherAccount);
      available.complete(true);
      await staleEdit;
      await reminders.sweep();
      expect(shown, isEmpty);
      expect(await store.load(account), {first: now});
    },
  );
}
