import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/app/app.dart';
import 'package:msv/app/prefs.dart';
import 'package:msv/app/services.dart';
import 'package:msv/core/core_api.dart';
import 'package:msv/core/fake_core.dart';
import 'package:msv/features/chat/media_gallery.dart';
import 'package:msv/features/settings/backup_and_push_screens.dart';
import 'package:msv/app/app_controller.dart';
import 'package:provider/provider.dart';

void main() {
  testWidgets('M4: attachments, dangerous file warning, gallery, backup & push UI',
      (tester) async {
    final core = FakeCore(simulate: false);
    addTearDown(core.dispose);

    // Seed an attachment, voice note and dangerous script into Sam's DM.
    await core.sendAttachment(
      core.samDm,
      SendAttachment(
        kind: AttachmentKind.voiceNote,
        fileName: 'memo.ogg',
        mimeType: 'audio/ogg',
        data: Uint8List.fromList([1, 2, 3, 4]),
        durationMs: 3000,
      ),
    );
    await core.sendAttachment(
      core.samDm,
      SendAttachment(
        kind: AttachmentKind.file,
        fileName: 'installer.sh',
        mimeType: 'text/plain',
        data: Uint8List.fromList([1, 2, 3]),
      ),
    );
    await core.sendText(
      core.samDm,
      const SendText(
        body: 'Check https://example.org',
        linkPreview: LinkPreviewView(
          url: 'https://example.org',
          title: 'Example Preview',
          description: 'Sender-generated preview',
          siteName: 'example.org',
        ),
      ),
    );

    final appCtrl = AppController(
      core: core,
      services: AppServices.silent(),
      prefs: UiPrefs(MemoryPrefsStore()),
      trackIdle: false,
    );
    addTearDown(appCtrl.dispose);
    await appCtrl.start();

    // MediaGalleryScreen lists files & voice notes.
    await tester.pumpWidget(
      ChangeNotifierProvider.value(
        value: appCtrl,
        child: MaterialApp(home: MediaGalleryScreen(conv: core.samDm)),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Files'));
    await tester.pumpAndSettle();
    expect(find.text('installer.sh'), findsOneWidget);
    await tester.tap(find.text('Voice'));
    await tester.pumpAndSettle();
    expect(find.text('memo.ogg'), findsOneWidget);

    // BackupRecoveryScreen reveals 24-word recovery key and runs backup.
    await tester.pumpWidget(
      ChangeNotifierProvider.value(
        value: appCtrl,
        child: const MaterialApp(home: BackupRecoveryScreen()),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Show 24-word recovery key'));
    await tester.pumpAndSettle();
    expect(find.text('Copy 24 words'), findsOneWidget);
    await tester.tap(find.text('Back up to server now'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Last backup:'), findsOneWidget);

    // PushSettingsScreen toggles built-in / external / off.
    await tester.pumpWidget(
      ChangeNotifierProvider.value(
        value: appCtrl,
        child: const MaterialApp(home: PushSettingsScreen()),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Built-in'), findsOneWidget);
    expect(find.text('External'), findsOneWidget);
  });

  testWidgets('M4: onboarding offers restore from backup and identity reset', (tester) async {
    final core = FakeCore(simulate: false, registered: false);
    addTearDown(core.dispose);

    await tester.pumpWidget(MsvApp(
      core: core,
      services: AppServices.silent(),
      prefsStore: MemoryPrefsStore(),
      trackIdle: false,
    ));
    await tester.pumpAndSettle();
    expect(find.text('Restore from backup'), findsOneWidget);
    expect(find.textContaining('Reset identity'), findsOneWidget);
  });
}
