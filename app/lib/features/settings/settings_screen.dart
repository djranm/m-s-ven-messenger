// Settings: profile, account, privacy, alerts, appearance, desktop, about.
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/prefs.dart';
import '../../app/routing.dart';
import '../../app/services.dart';
import '../../app/theme.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import '../../core/fake_core.dart';
import '../buddy_list/add_contact.dart';
import '../buddy_list/my_status.dart';
import '../devices/devices_screen.dart';
import '../../l10n/l10n.dart';
import 'backup_and_push_screens.dart';
import 'debug_menu.dart';
import 'guardian_approvals_screen.dart';

class SettingsScreen extends StatelessWidget {
  const SettingsScreen({super.key, this.embedded = false});

  /// True when shown as a phone tab (no back button).
  final bool embedded;

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final prefs = context.watch<UiPrefs>();
    final s = app.settings;
    void set(Settings n) => guard(context, () => app.updateSettings(n));

    return Scaffold(
      appBar: AppBar(title: Text(context.l10n.settings), automaticallyImplyLeading: !embedded),
      body: Constrained(
        child: ListView(
          children: [
            ListTile(
              leading: Avatar(
                  name: app.profile.displayName, image: app.profile.avatar, size: 44),
              title: Text(app.profile.displayName),
              subtitle: Text(app.account?.email ?? ''),
              trailing: const Icon(Icons.edit_outlined),
              onTap: () => showEditProfile(context),
            ),
            ListTile(
              leading: const Icon(Icons.chat_outlined),
              title: Text(context.l10n.personalMessage),
              subtitle: Text(app.profile.personalMessage.isEmpty
                  ? context.l10n.notSet
                  : app.profile.personalMessage),
              onTap: () => editPersonalMessage(context),
            ),
            ListTile(
              leading: const Icon(Icons.do_not_disturb_on_outlined),
              title: Text(context.l10n.awayMessage),
              subtitle: Text(
                  app.profile.awayMessage.isEmpty ? context.l10n.notSet : app.profile.awayMessage),
              onTap: () => editAwayMessage(context),
            ),
            SwitchListTile(
              secondary: const Icon(Icons.remove_circle_outline),
              title: Text(context.l10n.presenceBusy),
              subtitle: Text(context.l10n.busySubtitle),
              value: app.busy,
              onChanged: (v) => guard(context, () => app.setBusy(v)),
            ),

            SectionHeader(context.l10n.sectionAccount),
            ListTile(
              leading: const Icon(Icons.alternate_email),
              title: Text(context.l10n.email),
              subtitle: Text(app.account?.email ?? ''),
              trailing: Text(context.l10n.change),
              onTap: () => _changeEmail(context, app),
            ),
            ListTile(
              leading: const Icon(Icons.devices),
              title: Text(context.l10n.devices),
              subtitle: Text(context.l10n.devicesSubtitle),
              onTap: () => AppNav.push(context, const DevicesScreen(), name: '/devices'),
            ),
            ListTile(
              leading: const Icon(Icons.link),
              title: Text(context.l10n.createInviteLink),
              subtitle: Text(context.l10n.createInviteLinkSubtitle),
              onTap: () async {
                final link = await guard(context, () => app.core.createInvite());
                if (link != null && context.mounted) await showInviteLink(context, link);
              },
            ),

            ListTile(
              leading: const Icon(Icons.rule),
              title: const Text('Guardian approvals'),
              onTap: () => AppNav.push(context, const GuardianApprovalsScreen(), name: '/settings/guardian'),
            ),
            SectionHeader(context.l10n.sectionPrivacy),
            SwitchListTile(
              key: const ValueKey('set-last-seen-sharing'),
              title: Text(context.l10n.lastSeenSharing),
              subtitle: Text(context.l10n.lastSeenSharingHint),
              value: app.lastSeenSharing,
              onChanged: app.connection.kind != ConnectionKind.online || app.changingLastSeenSharing
                  ? null
                  : (v) => guard(context, () => app.setLastSeenSharing(v)),
            ),
            SwitchListTile(
              key: const ValueKey('set-read-receipts'),
              title: Text(context.l10n.readReceipts),
              subtitle: Text(context.l10n.reciprocalSettingHint),
              value: s.readReceipts,
              onChanged: (v) => set(s.copyWith(readReceipts: v)),
            ),
            SwitchListTile(
              key: const ValueKey('set-typing'),
              title: Text(context.l10n.typingIndicators),
              subtitle: Text(context.l10n.reciprocalSettingHint),
              value: s.typingIndicators,
              onChanged: (v) => set(s.copyWith(typingIndicators: v)),
            ),
            SwitchListTile(
              key: const ValueKey('set-discoverable'),
              title: Text(context.l10n.discoverable),
              subtitle: Text(context.l10n.discoverableSubtitle),
              value: s.discoverable,
              onChanged: (v) => set(s.copyWith(discoverable: v)),
            ),
            ListTile(
              title: Text(context.l10n.urgentAllowedFrom),
              subtitle: Text(_urgentSummary(context, app)),
              trailing: const Icon(Icons.chevron_right),
              onTap: () =>
                  AppNav.push(context, const UrgentAllowlistScreen(), name: '/settings/urgent'),
            ),

            SectionHeader(context.l10n.sectionAlerts),
            SwitchListTile(
              key: const ValueKey('set-nudges'),
              title: Text(context.l10n.acceptNudges),
              subtitle: Text(context.l10n.acceptNudgesSubtitle),
              value: s.nudges,
              onChanged: (v) => set(s.copyWith(nudges: v)),
            ),
            SwitchListTile(
              key: const ValueKey('set-sounds'),
              title: Text(context.l10n.sounds),
              subtitle: Text(context.l10n.soundsSubtitle),
              value: s.sounds,
              onChanged: (v) => set(s.copyWith(sounds: v)),
            ),
            if (s.sounds)
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16),
                child: Wrap(spacing: 8, children: [
                  for (final k in SoundKind.values)
                    ActionChip(
                      avatar: const Icon(Icons.play_arrow, size: 18),
                      label: Text(switch (k) {
                        SoundKind.signIn => context.l10n.soundSignIn,
                        SoundKind.message => context.l10n.soundMessage,
                        SoundKind.nudge => context.l10n.soundNudge,
                      }),
                      onPressed: () => app.services.sound.play(k),
                    ),
                ]),
              ),

            SectionHeader(context.l10n.sectionAppearance),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(context.l10n.theme),
                  const SizedBox(height: 8),
                  SegmentedButton<ThemeMode>(
                    segments: [
                      ButtonSegment(value: ThemeMode.system, label: Text(context.l10n.themeSystem)),
                      ButtonSegment(value: ThemeMode.light, label: Text(context.l10n.themeLight)),
                      ButtonSegment(value: ThemeMode.dark, label: Text(context.l10n.themeDark)),
                    ],
                    selected: {prefs.themeMode},
                    onSelectionChanged: (v) => prefs.update(themeMode: v.first),
                  ),
                  const SizedBox(height: 16),
                  Text(context.l10n.skin),
                  const SizedBox(height: 8),
                  SegmentedButton<Skin>(
                    segments: [
                      for (final k in Skin.values)
                        ButtonSegment(
                          value: k,
                          label: Text(switch (k) {
                            Skin.modern => context.l10n.skinModern,
                            Skin.classic => context.l10n.skinClassic,
                          }),
                        ),
                    ],
                    selected: {prefs.skin},
                    onSelectionChanged: (v) => prefs.update(skin: v.first),
                  ),
                ],
              ),
            ),
            SwitchListTile(
              title: Text(context.l10n.emoticonsSetting),
              subtitle: Text(context.l10n.emoticonsSettingSubtitle),
              value: prefs.emoticons,
              onChanged: (v) => prefs.update(emoticons: v),
            ),
            SwitchListTile(
              title: Text(context.l10n.enterSends),
              subtitle: Text(context.l10n.enterSendsSubtitle),
              value: prefs.enterSends,
              onChanged: (v) => prefs.update(enterSends: v),
            ),
            ListTile(
              dense: true,
              leading: const Icon(Icons.accessibility_new),
              title: Text(context.l10n.settingsAccessibilityNote),
            ),

            if (app.hasTray) ...[
              SectionHeader(context.l10n.sectionDesktop),
              SwitchListTile(
                title: Text(context.l10n.closeToTray),
                value: prefs.closeToTray,
                onChanged: (v) => prefs.update(closeToTray: v),
              ),
            ],

            const SectionHeader('Media & downloads'),
            SwitchListTile(
              key: const ValueKey('set-link-previews'),
              title: const Text('Link previews'),
              subtitle: const Text('Generated on your device before encrypting; the server never fetches URLs'),
              value: s.linkPreviews,
              onChanged: (v) => set(s.copyWith(linkPreviews: v)),
            ),
            SwitchListTile(
              title: const Text('Auto-download media on Wi-Fi / desktop'),
              subtitle: Text(s.autoDownloadUnmetered > 0
                  ? 'Up to ${s.autoDownloadUnmetered ~/ (1024 * 1024)} MB automatically'
                  : 'Manual download only'),
              value: s.autoDownloadUnmetered > 0,
              onChanged: (v) => set(s.copyWith(autoDownloadUnmetered: v ? 10 * 1024 * 1024 : 0)),
            ),
            SwitchListTile(
              title: const Text('Auto-download on metered connections'),
              subtitle: Text(s.autoDownloadMetered > 0
                  ? 'Up to ${s.autoDownloadMetered ~/ (1024 * 1024)} MB on mobile data'
                  : 'Manual download only on mobile data'),
              value: s.autoDownloadMetered > 0,
              onChanged: (v) => set(s.copyWith(autoDownloadMetered: v ? 1024 * 1024 : 0)),
            ),

            const SectionHeader('Backups, push & account'),
            ListTile(
              leading: const Icon(Icons.backup_outlined),
              title: const Text('Backups & recovery key'),
              subtitle: const Text('24-word recovery key, encrypted server backup, export file'),
              onTap: () => AppNav.push(context, const BackupRecoveryScreen(), name: '/backup'),
            ),
            ListTile(
              leading: const Icon(Icons.notifications_active_outlined),
              title: const Text('Background & UnifiedPush'),
              subtitle: const Text('Built-in background connection or external distributor (no FCM)'),
              onTap: () => AppNav.push(context, const PushSettingsScreen(), name: '/push'),
            ),
            ListTile(
              leading: Icon(Icons.delete_forever_outlined, color: Theme.of(context).colorScheme.error),
              title: Text('Delete account…',
                  style: TextStyle(color: Theme.of(context).colorScheme.error)),
              subtitle: const Text('Permanently delete account, queues and server blobs'),
              onTap: () => _deleteAccount(context, app),
            ),

            SectionHeader(context.l10n.sectionAbout),
            ListTile(
              title: Text(context.l10n.aboutVersion('0.1.0')),
              subtitle: Text(context.l10n.aboutLicense),
            ),
            if (app.core is FakeCore)
              ListTile(
                leading: const Icon(Icons.science_outlined),
                title: Text(context.l10n.demoMode),
                subtitle: Text(context.l10n.demoModeSubtitle),
                onTap: () => showDebugMenu(context),
              ),
            const SizedBox(height: 24),
          ],
        ),
      ),
    );
  }

  String _urgentSummary(BuildContext context, AppController app) {
    final n = app.accepted.where((c) => c.urgentAllowed).length;
    return context.l10n.urgentAllowedSummary(n);
  }

  Future<void> _changeEmail(BuildContext context, AppController app) async {
    final r = await showDialog<(String, String)>(
      context: context,
      builder: (_) => const _ChangeEmailDialog(),
    );
    if (r != null && context.mounted) {
      await guard(context, () => app.changeEmail(r.$1.trim(), r.$2), success: context.l10n.emailChanged);
    }
  }

  Future<void> _deleteAccount(BuildContext context, AppController app) async {
    final ctrl = TextEditingController();
    final pw = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Delete account permanently'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const Text(
              'This permanently deletes your account, queued messages and blobs on the server, '
              'and wipes this device. Enter your password to confirm.',
            ),
            const SizedBox(height: 12),
            TextField(
              controller: ctrl,
              obscureText: true,
              decoration: const InputDecoration(labelText: 'Password'),
            ),
          ],
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, ctrl.text),
            child: const Text('Delete account'),
          ),
        ],
      ),
    );
    ctrl.dispose();
    if (pw != null && pw.isNotEmpty && context.mounted) {
      await guard(context, () => app.deleteAccount(pw));
    }
  }
}

class _ChangeEmailDialog extends StatefulWidget {
  const _ChangeEmailDialog();

  @override
  State<_ChangeEmailDialog> createState() => _ChangeEmailDialogState();
}

class _ChangeEmailDialogState extends State<_ChangeEmailDialog> {
  final _email = TextEditingController();
  final _password = TextEditingController();

  @override
  void dispose() {
    _email.dispose();
    _password.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text(context.l10n.changeEmail),
      content: Column(mainAxisSize: MainAxisSize.min, children: [
        TextField(
          controller: _email,
          autofocus: true,
          keyboardType: TextInputType.emailAddress,
          decoration: InputDecoration(labelText: context.l10n.newEmail),
        ),
        TextField(
          controller: _password,
          obscureText: true,
          decoration: InputDecoration(labelText: context.l10n.currentPassword),
        ),
      ]),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: Text(context.l10n.cancel)),
        FilledButton(
          onPressed: () => Navigator.pop(context, (_email.text, _password.text)),
          child: Text(context.l10n.change),
        ),
      ],
    );
  }
}

class UrgentAllowlistScreen extends StatelessWidget {
  const UrgentAllowlistScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final contacts = app.accepted..sort((a, b) => a.displayName.compareTo(b.displayName));
    return Scaffold(
      appBar: AppBar(title: Text(context.l10n.urgentMessages)),
      body: Constrained(
        child: ListView(
          children: [
            Padding(
              padding: const EdgeInsets.all(16),
              child: Text(context.l10n.urgentAllowlistIntro),
            ),
            for (final c in contacts)
              SwitchListTile(
                secondary: Avatar(name: c.displayName, image: c.profile?.avatar),
                title: Text(c.displayName),
                value: c.urgentAllowed,
                onChanged: (v) => guard(context, () => app.core.allowUrgent(c.accountId, v)),
              ),
          ],
        ),
      ),
    );
  }
}
