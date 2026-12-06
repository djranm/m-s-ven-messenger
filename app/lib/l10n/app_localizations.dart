// ignore_for_file: deprecated_member_use
import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:material_ui/material_ui.dart' show GlobalMaterialLocalizations;
import 'package:intl/intl.dart' as intl;

import 'app_localizations_en.dart';

// ignore_for_file: type=lint

/// Callers can lookup localized strings with an instance of AppLocalizations
/// returned by `AppLocalizations.of(context)`.
///
/// Applications need to include `AppLocalizations.delegate()` in their app's
/// `localizationDelegates` list, and the locales they support in the app's
/// `supportedLocales` list. For example:
///
/// ```dart
/// import 'l10n/app_localizations.dart';
///
/// return MaterialApp(
///   localizationsDelegates: AppLocalizations.localizationsDelegates,
///   supportedLocales: AppLocalizations.supportedLocales,
///   home: MyApplicationHome(),
/// );
/// ```
///
/// ## Update pubspec.yaml
///
/// Please make sure to update your pubspec.yaml to include the following
/// packages:
///
/// ```yaml
/// dependencies:
///   # Internationalization support.
///   flutter_localizations:
///     sdk: flutter
///   intl: any # Use the pinned version from flutter_localizations
///
///   # Rest of dependencies
/// ```
///
/// ## iOS Applications
///
/// iOS applications define key application metadata, including supported
/// locales, in an Info.plist file that is built into the application bundle.
/// To configure the locales supported by your app, you’ll need to edit this
/// file.
///
/// First, open your project’s ios/Runner.xcworkspace Xcode workspace file.
/// Then, in the Project Navigator, open the Info.plist file under the Runner
/// project’s Runner folder.
///
/// Next, select the Information Property List item, select Add Item from the
/// Editor menu, then select Localizations from the pop-up menu.
///
/// Select and expand the newly-created Localizations item then, for each
/// locale your application supports, add a new item and select the locale
/// you wish to add from the pop-up menu in the Value field. This list should
/// be consistent with the languages listed in the AppLocalizations.supportedLocales
/// property.
abstract class AppLocalizations {
  AppLocalizations(String locale)
    : localeName = intl.Intl.canonicalizedLocale(locale.toString());

  final String localeName;

  static AppLocalizations of(BuildContext context) {
    return Localizations.of<AppLocalizations>(context, AppLocalizations)!;
  }

  static const LocalizationsDelegate<AppLocalizations> delegate =
      _AppLocalizationsDelegate();

  /// A list of this localizations delegate along with the default localizations
  /// delegates.
  ///
  /// Returns a list of localizations delegates containing this delegate along with
  /// GlobalMaterialLocalizations.delegates.
  ///
  /// Additional delegates can be added by appending to this list in
  /// MaterialApp. This list does not have to be used at all if a custom list
  /// of delegates is preferred or required.
  static const List<LocalizationsDelegate<dynamic>> localizationsDelegates =
      <LocalizationsDelegate<dynamic>>[
        delegate,
        ...GlobalMaterialLocalizations.delegates,
      ];

  /// A list of this localizations delegate's supported locales.
  static const List<Locale> supportedLocales = <Locale>[Locale('en')];

  /// No description provided for @deviceDesktop.
  ///
  /// In en, this message translates to:
  /// **'desktop'**
  String get deviceDesktop;

  /// No description provided for @devicePhone.
  ///
  /// In en, this message translates to:
  /// **'phone'**
  String get devicePhone;

  /// No description provided for @deviceBot.
  ///
  /// In en, this message translates to:
  /// **'bot'**
  String get deviceBot;

  /// No description provided for @presenceBot.
  ///
  /// In en, this message translates to:
  /// **'Bot'**
  String get presenceBot;

  /// No description provided for @presenceOffline.
  ///
  /// In en, this message translates to:
  /// **'Offline'**
  String get presenceOffline;

  /// No description provided for @lastSeenToday.
  ///
  /// In en, this message translates to:
  /// **'Last seen today'**
  String get lastSeenToday;

  /// No description provided for @lastSeenThisWeek.
  ///
  /// In en, this message translates to:
  /// **'Last seen this week'**
  String get lastSeenThisWeek;

  /// No description provided for @presenceWithLastSeen.
  ///
  /// In en, this message translates to:
  /// **'{presence} — {lastSeen}'**
  String presenceWithLastSeen(String presence, String lastSeen);

  /// No description provided for @presenceBusy.
  ///
  /// In en, this message translates to:
  /// **'Busy'**
  String get presenceBusy;

  /// No description provided for @presenceActive.
  ///
  /// In en, this message translates to:
  /// **'Active'**
  String get presenceActive;

  /// No description provided for @presenceIdle.
  ///
  /// In en, this message translates to:
  /// **'Idle'**
  String get presenceIdle;

  /// No description provided for @presenceBusyOn.
  ///
  /// In en, this message translates to:
  /// **'Busy · {device}'**
  String presenceBusyOn(String device);

  /// No description provided for @presenceActiveOn.
  ///
  /// In en, this message translates to:
  /// **'Active on {device}'**
  String presenceActiveOn(String device);

  /// No description provided for @presenceIdleOn.
  ///
  /// In en, this message translates to:
  /// **'Idle · {device}'**
  String presenceIdleOn(String device);

  /// No description provided for @yesterday.
  ///
  /// In en, this message translates to:
  /// **'Yesterday'**
  String get yesterday;

  /// No description provided for @today.
  ///
  /// In en, this message translates to:
  /// **'Today'**
  String get today;

  /// No description provided for @disappearingOff.
  ///
  /// In en, this message translates to:
  /// **'Off'**
  String get disappearingOff;

  /// No description provided for @durationWeeks.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 week} other{{count} weeks}}'**
  String durationWeeks(int count);

  /// No description provided for @durationDays.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 day} other{{count} days}}'**
  String durationDays(int count);

  /// No description provided for @durationHours.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 hour} other{{count} hours}}'**
  String durationHours(int count);

  /// No description provided for @durationMinutes.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 minute} other{{count} minutes}}'**
  String durationMinutes(int count);

  /// No description provided for @durationSeconds.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 second} other{{count} seconds}}'**
  String durationSeconds(int count);

  /// No description provided for @statusQueued.
  ///
  /// In en, this message translates to:
  /// **'Queued'**
  String get statusQueued;

  /// No description provided for @statusSent.
  ///
  /// In en, this message translates to:
  /// **'Sent'**
  String get statusSent;

  /// No description provided for @statusDelivered.
  ///
  /// In en, this message translates to:
  /// **'Delivered'**
  String get statusDelivered;

  /// No description provided for @statusRead.
  ///
  /// In en, this message translates to:
  /// **'Read'**
  String get statusRead;

  /// No description provided for @statusFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get statusFailed;

  /// No description provided for @eventMemberAdded.
  ///
  /// In en, this message translates to:
  /// **'{by} added {who}'**
  String eventMemberAdded(String by, String who);

  /// No description provided for @eventMemberRemoved.
  ///
  /// In en, this message translates to:
  /// **'{by} removed {who}'**
  String eventMemberRemoved(String by, String who);

  /// No description provided for @eventMemberLeft.
  ///
  /// In en, this message translates to:
  /// **'{who} left'**
  String eventMemberLeft(String who);

  /// No description provided for @eventRenamed.
  ///
  /// In en, this message translates to:
  /// **'{by} renamed the group to \"{name}\"'**
  String eventRenamed(String by, String name);

  /// No description provided for @eventDeviceAdded.
  ///
  /// In en, this message translates to:
  /// **'{who} added a {device}'**
  String eventDeviceAdded(String who, String device);

  /// No description provided for @eventKeyChanged.
  ///
  /// In en, this message translates to:
  /// **'{who}\'s safety number changed'**
  String eventKeyChanged(String who);

  /// No description provided for @eventDisappearingOff.
  ///
  /// In en, this message translates to:
  /// **'{by} turned off disappearing messages'**
  String eventDisappearingOff(String by);

  /// No description provided for @eventDisappearingSet.
  ///
  /// In en, this message translates to:
  /// **'{by} set messages to disappear after {duration}'**
  String eventDisappearingSet(String by, String duration);

  /// No description provided for @eventAdminMade.
  ///
  /// In en, this message translates to:
  /// **'{by} made {who} an admin'**
  String eventAdminMade(String by, String who);

  /// No description provided for @eventAdminRemoved.
  ///
  /// In en, this message translates to:
  /// **'{by} removed {who} as admin'**
  String eventAdminRemoved(String by, String who);

  /// No description provided for @eventAvatarChanged.
  ///
  /// In en, this message translates to:
  /// **'{by} changed the group picture'**
  String eventAvatarChanged(String by);

  /// No description provided for @previewDeleted.
  ///
  /// In en, this message translates to:
  /// **'Message deleted'**
  String get previewDeleted;

  /// No description provided for @previewNudge.
  ///
  /// In en, this message translates to:
  /// **'{name} sent a nudge!'**
  String previewNudge(String name);

  /// No description provided for @previewUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Unsupported message (update m-s-ven)'**
  String get previewUnsupported;

  /// Product name; normally not translated.
  ///
  /// In en, this message translates to:
  /// **'m-s-ven'**
  String get appName;

  /// No description provided for @open.
  ///
  /// In en, this message translates to:
  /// **'Open'**
  String get open;

  /// No description provided for @nudgeReceived.
  ///
  /// In en, this message translates to:
  /// **'{name} sent you a nudge!'**
  String nudgeReceived(String name);

  /// No description provided for @you.
  ///
  /// In en, this message translates to:
  /// **'You'**
  String get you;

  /// No description provided for @someone.
  ///
  /// In en, this message translates to:
  /// **'Someone'**
  String get someone;

  /// No description provided for @activeAlertTitle.
  ///
  /// In en, this message translates to:
  /// **'{name} is now active on {device}'**
  String activeAlertTitle(String name, String device);

  /// No description provided for @safetyNumberChangedTitle.
  ///
  /// In en, this message translates to:
  /// **'{name}\'s safety number changed'**
  String safetyNumberChangedTitle(String name);

  /// No description provided for @safetyNumberChangedBody.
  ///
  /// In en, this message translates to:
  /// **'Verify it before sharing anything sensitive.'**
  String get safetyNumberChangedBody;

  /// No description provided for @notifyReply.
  ///
  /// In en, this message translates to:
  /// **'Reply'**
  String get notifyReply;

  /// No description provided for @notifySend.
  ///
  /// In en, this message translates to:
  /// **'Send'**
  String get notifySend;

  /// No description provided for @notifyMarkRead.
  ///
  /// In en, this message translates to:
  /// **'Mark as read'**
  String get notifyMarkRead;

  /// No description provided for @notifyChannelUrgent.
  ///
  /// In en, this message translates to:
  /// **'Urgent messages'**
  String get notifyChannelUrgent;

  /// No description provided for @notifyChannelMessages.
  ///
  /// In en, this message translates to:
  /// **'Messages'**
  String get notifyChannelMessages;

  /// No description provided for @notifyReplyHint.
  ///
  /// In en, this message translates to:
  /// **'Reply…'**
  String get notifyReplyHint;

  /// No description provided for @trayShow.
  ///
  /// In en, this message translates to:
  /// **'Show m-s-ven'**
  String get trayShow;

  /// No description provided for @trayBusy.
  ///
  /// In en, this message translates to:
  /// **'Busy'**
  String get trayBusy;

  /// No description provided for @trayQuit.
  ///
  /// In en, this message translates to:
  /// **'Quit'**
  String get trayQuit;

  /// No description provided for @trayTooltip.
  ///
  /// In en, this message translates to:
  /// **'m-s-ven · {status}'**
  String trayTooltip(String status);

  /// No description provided for @trayTooltipUnread.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{m-s-ven · {status} · 1 unread} other{m-s-ven · {status} · {count} unread}}'**
  String trayTooltipUnread(String status, int count);

  /// No description provided for @chatsWithUnread.
  ///
  /// In en, this message translates to:
  /// **'Chats ({count})'**
  String chatsWithUnread(int count);

  /// No description provided for @offlineRetrying.
  ///
  /// In en, this message translates to:
  /// **'{seconds, plural, =1{Offline · retrying in 1 s} other{Offline · retrying in {seconds} s}}'**
  String offlineRetrying(int seconds);

  /// No description provided for @cancel.
  ///
  /// In en, this message translates to:
  /// **'Cancel'**
  String get cancel;

  /// No description provided for @save.
  ///
  /// In en, this message translates to:
  /// **'Save'**
  String get save;

  /// No description provided for @ok.
  ///
  /// In en, this message translates to:
  /// **'OK'**
  String get ok;

  /// No description provided for @quit.
  ///
  /// In en, this message translates to:
  /// **'Quit'**
  String get quit;

  /// No description provided for @routingMessageUnavailable.
  ///
  /// In en, this message translates to:
  /// **'That message isn\'t available on this device'**
  String get routingMessageUnavailable;

  /// No description provided for @skinModern.
  ///
  /// In en, this message translates to:
  /// **'Modern'**
  String get skinModern;

  /// No description provided for @skinClassic.
  ///
  /// In en, this message translates to:
  /// **'Classic'**
  String get skinClassic;

  /// No description provided for @aboutVersion.
  ///
  /// In en, this message translates to:
  /// **'m-s-ven {version}'**
  String aboutVersion(String version);

  /// No description provided for @aboutLicense.
  ///
  /// In en, this message translates to:
  /// **'GNU AGPL-3.0. Sounds and tray icons are generated by tool/gen_assets.dart (no third-party assets).'**
  String get aboutLicense;

  /// No description provided for @urgentAllowlistIntro.
  ///
  /// In en, this message translates to:
  /// **'Messages these people mark as urgent alert you even while you are Busy or have muted the chat.'**
  String get urgentAllowlistIntro;

  /// No description provided for @urgentAllowedSummary.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =0{Nobody} =1{1 contact} other{{count} contacts}}'**
  String urgentAllowedSummary(int count);

  /// No description provided for @emailChanged.
  ///
  /// In en, this message translates to:
  /// **'Email changed'**
  String get emailChanged;

  /// No description provided for @settings.
  ///
  /// In en, this message translates to:
  /// **'Settings'**
  String get settings;

  /// No description provided for @personalMessage.
  ///
  /// In en, this message translates to:
  /// **'Personal message'**
  String get personalMessage;

  /// No description provided for @notSet.
  ///
  /// In en, this message translates to:
  /// **'Not set'**
  String get notSet;

  /// No description provided for @awayMessage.
  ///
  /// In en, this message translates to:
  /// **'Away message'**
  String get awayMessage;

  /// No description provided for @busySubtitle.
  ///
  /// In en, this message translates to:
  /// **'Silences alerts; contacts see you as Busy'**
  String get busySubtitle;

  /// No description provided for @sectionAccount.
  ///
  /// In en, this message translates to:
  /// **'Account'**
  String get sectionAccount;

  /// No description provided for @email.
  ///
  /// In en, this message translates to:
  /// **'Email'**
  String get email;

  /// No description provided for @change.
  ///
  /// In en, this message translates to:
  /// **'Change'**
  String get change;

  /// No description provided for @devices.
  ///
  /// In en, this message translates to:
  /// **'Devices'**
  String get devices;

  /// No description provided for @devicesSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Link or remove devices'**
  String get devicesSubtitle;

  /// No description provided for @createInviteLink.
  ///
  /// In en, this message translates to:
  /// **'Create an invite link'**
  String get createInviteLink;

  /// No description provided for @createInviteLinkSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Invite a friend to your server and your buddy list'**
  String get createInviteLinkSubtitle;

  /// No description provided for @sectionPrivacy.
  ///
  /// In en, this message translates to:
  /// **'Privacy'**
  String get sectionPrivacy;

  /// No description provided for @lastSeenSharing.
  ///
  /// In en, this message translates to:
  /// **'Share last seen'**
  String get lastSeenSharing;

  /// No description provided for @lastSeenSharingHint.
  ///
  /// In en, this message translates to:
  /// **'Only accepted contacts who also share can see ‘today’ or ‘this week’. Off by default.'**
  String get lastSeenSharingHint;

  /// No description provided for @readReceipts.
  ///
  /// In en, this message translates to:
  /// **'Read receipts'**
  String get readReceipts;

  /// No description provided for @reciprocalSettingHint.
  ///
  /// In en, this message translates to:
  /// **'If off, you won\'t see others\' either'**
  String get reciprocalSettingHint;

  /// No description provided for @typingIndicators.
  ///
  /// In en, this message translates to:
  /// **'Typing indicators'**
  String get typingIndicators;

  /// No description provided for @discoverable.
  ///
  /// In en, this message translates to:
  /// **'Discoverable by email'**
  String get discoverable;

  /// No description provided for @discoverableSubtitle.
  ///
  /// In en, this message translates to:
  /// **'People who know your email can send you a contact request'**
  String get discoverableSubtitle;

  /// No description provided for @urgentAllowedFrom.
  ///
  /// In en, this message translates to:
  /// **'Urgent messages allowed from'**
  String get urgentAllowedFrom;

  /// No description provided for @sectionAlerts.
  ///
  /// In en, this message translates to:
  /// **'Alerts'**
  String get sectionAlerts;

  /// No description provided for @acceptNudges.
  ///
  /// In en, this message translates to:
  /// **'Accept nudges'**
  String get acceptNudges;

  /// No description provided for @acceptNudgesSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Shakes the window and plays a buzz'**
  String get acceptNudgesSubtitle;

  /// No description provided for @sounds.
  ///
  /// In en, this message translates to:
  /// **'Sounds'**
  String get sounds;

  /// No description provided for @soundsSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Sign-in alert, new message and nudge'**
  String get soundsSubtitle;

  /// No description provided for @soundSignIn.
  ///
  /// In en, this message translates to:
  /// **'Sign-in'**
  String get soundSignIn;

  /// No description provided for @soundMessage.
  ///
  /// In en, this message translates to:
  /// **'Message'**
  String get soundMessage;

  /// No description provided for @soundNudge.
  ///
  /// In en, this message translates to:
  /// **'Nudge'**
  String get soundNudge;

  /// No description provided for @sectionAppearance.
  ///
  /// In en, this message translates to:
  /// **'Appearance'**
  String get sectionAppearance;

  /// No description provided for @theme.
  ///
  /// In en, this message translates to:
  /// **'Theme'**
  String get theme;

  /// No description provided for @skin.
  ///
  /// In en, this message translates to:
  /// **'Skin'**
  String get skin;

  /// No description provided for @emoticonsSetting.
  ///
  /// In en, this message translates to:
  /// **'Show text emoticons as emoji'**
  String get emoticonsSetting;

  /// No description provided for @emoticonsSettingSubtitle.
  ///
  /// In en, this message translates to:
  /// **':) becomes 🙂, (y) becomes 👍'**
  String get emoticonsSettingSubtitle;

  /// No description provided for @enterSends.
  ///
  /// In en, this message translates to:
  /// **'Enter sends'**
  String get enterSends;

  /// No description provided for @enterSendsSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Shift+Enter for a new line'**
  String get enterSendsSubtitle;

  /// No description provided for @sectionDesktop.
  ///
  /// In en, this message translates to:
  /// **'Desktop'**
  String get sectionDesktop;

  /// No description provided for @closeToTray.
  ///
  /// In en, this message translates to:
  /// **'Keep running in the tray when closed'**
  String get closeToTray;

  /// No description provided for @sectionAbout.
  ///
  /// In en, this message translates to:
  /// **'About'**
  String get sectionAbout;

  /// No description provided for @demoMode.
  ///
  /// In en, this message translates to:
  /// **'Demo mode: simulate events'**
  String get demoMode;

  /// No description provided for @demoModeSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Running against the in-memory fake core'**
  String get demoModeSubtitle;

  /// No description provided for @changeEmail.
  ///
  /// In en, this message translates to:
  /// **'Change email'**
  String get changeEmail;

  /// No description provided for @newEmail.
  ///
  /// In en, this message translates to:
  /// **'New email'**
  String get newEmail;

  /// No description provided for @currentPassword.
  ///
  /// In en, this message translates to:
  /// **'Current password'**
  String get currentPassword;

  /// No description provided for @urgentMessages.
  ///
  /// In en, this message translates to:
  /// **'Urgent messages'**
  String get urgentMessages;

  /// No description provided for @simulateTitle.
  ///
  /// In en, this message translates to:
  /// **'Simulate'**
  String get simulateTitle;

  /// No description provided for @simulateTip.
  ///
  /// In en, this message translates to:
  /// **'Tip: send a message containing #fail to see a failed message.'**
  String get simulateTip;

  /// No description provided for @searchHint.
  ///
  /// In en, this message translates to:
  /// **'Search messages, buddies, or paste a message link'**
  String get searchHint;

  /// No description provided for @searchNothingFound.
  ///
  /// In en, this message translates to:
  /// **'Nothing found on this device'**
  String get searchNothingFound;

  /// No description provided for @searchPrivacyNote.
  ///
  /// In en, this message translates to:
  /// **'Search runs on this device only. Your server never sees your messages.'**
  String get searchPrivacyNote;

  /// No description provided for @memberCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 member} other{{count} members}}'**
  String memberCount(int count);

  /// No description provided for @searchMessagesSection.
  ///
  /// In en, this message translates to:
  /// **'Messages ({count})'**
  String searchMessagesSection(int count);

  /// No description provided for @chat.
  ///
  /// In en, this message translates to:
  /// **'Chat'**
  String get chat;

  /// No description provided for @clear.
  ///
  /// In en, this message translates to:
  /// **'Clear'**
  String get clear;

  /// No description provided for @openMessageLink.
  ///
  /// In en, this message translates to:
  /// **'Open message link'**
  String get openMessageLink;

  /// No description provided for @buddies.
  ///
  /// In en, this message translates to:
  /// **'Buddies'**
  String get buddies;

  /// No description provided for @groups.
  ///
  /// In en, this message translates to:
  /// **'Groups'**
  String get groups;

  /// No description provided for @contactRequestsSection.
  ///
  /// In en, this message translates to:
  /// **'Contact requests ({count})'**
  String contactRequestsSection(int count);

  /// No description provided for @otherContacts.
  ///
  /// In en, this message translates to:
  /// **'Other contacts'**
  String get otherContacts;

  /// No description provided for @blocked.
  ///
  /// In en, this message translates to:
  /// **'Blocked'**
  String get blocked;

  /// No description provided for @groupHeaderCount.
  ///
  /// In en, this message translates to:
  /// **'{title} ({count})'**
  String groupHeaderCount(String title, int count);

  /// No description provided for @groupHeaderOnline.
  ///
  /// In en, this message translates to:
  /// **'{title} ({online}/{count})'**
  String groupHeaderOnline(String title, int online, int count);

  /// No description provided for @newBuddyGroup.
  ///
  /// In en, this message translates to:
  /// **'New buddy group'**
  String get newBuddyGroup;

  /// No description provided for @name.
  ///
  /// In en, this message translates to:
  /// **'Name'**
  String get name;

  /// No description provided for @renameBuddyGroup.
  ///
  /// In en, this message translates to:
  /// **'Rename buddy group'**
  String get renameBuddyGroup;

  /// No description provided for @renameGroup.
  ///
  /// In en, this message translates to:
  /// **'Rename group'**
  String get renameGroup;

  /// No description provided for @deleteBuddyGroup.
  ///
  /// In en, this message translates to:
  /// **'Delete group (keeps contacts)'**
  String get deleteBuddyGroup;

  /// No description provided for @wantsToAddYou.
  ///
  /// In en, this message translates to:
  /// **'{email} wants to add you'**
  String wantsToAddYou(String email);

  /// No description provided for @optionsFor.
  ///
  /// In en, this message translates to:
  /// **'Options for {name}'**
  String optionsFor(String name);

  /// No description provided for @unblock.
  ///
  /// In en, this message translates to:
  /// **'Unblock'**
  String get unblock;

  /// No description provided for @block.
  ///
  /// In en, this message translates to:
  /// **'Block'**
  String get block;

  /// No description provided for @nicknameFor.
  ///
  /// In en, this message translates to:
  /// **'Nickname for {name}'**
  String nicknameFor(String name);

  /// No description provided for @moveTo.
  ///
  /// In en, this message translates to:
  /// **'Move {name} to'**
  String moveTo(String name);

  /// No description provided for @activeAlertsOff.
  ///
  /// In en, this message translates to:
  /// **'Active alerts off for {name}'**
  String activeAlertsOff(String name);

  /// No description provided for @activeAlertsOn.
  ///
  /// In en, this message translates to:
  /// **'You\'ll be alerted when {name} becomes active'**
  String activeAlertsOn(String name);

  /// No description provided for @blockConfirmTitle.
  ///
  /// In en, this message translates to:
  /// **'Block {name}?'**
  String blockConfirmTitle(String name);

  /// No description provided for @blockConfirmBody.
  ///
  /// In en, this message translates to:
  /// **'They won\'t be able to message you or see your presence. They aren\'t told.'**
  String get blockConfirmBody;

  /// No description provided for @removeContactTitle.
  ///
  /// In en, this message translates to:
  /// **'Remove {name}?'**
  String removeContactTitle(String name);

  /// No description provided for @removeContactBody.
  ///
  /// In en, this message translates to:
  /// **'They will disappear from your buddy list. Your chat history stays on this device.'**
  String get removeContactBody;

  /// No description provided for @remove.
  ///
  /// In en, this message translates to:
  /// **'Remove'**
  String get remove;

  /// No description provided for @findABuddy.
  ///
  /// In en, this message translates to:
  /// **'Find a buddy'**
  String get findABuddy;

  /// No description provided for @noBuddiesYet.
  ///
  /// In en, this message translates to:
  /// **'No buddies yet.'**
  String get noBuddiesYet;

  /// No description provided for @addContact.
  ///
  /// In en, this message translates to:
  /// **'Add a contact'**
  String get addContact;

  /// No description provided for @groupOptions.
  ///
  /// In en, this message translates to:
  /// **'Group options'**
  String get groupOptions;

  /// No description provided for @decline.
  ///
  /// In en, this message translates to:
  /// **'Decline'**
  String get decline;

  /// No description provided for @accept.
  ///
  /// In en, this message translates to:
  /// **'Accept'**
  String get accept;

  /// No description provided for @waitingForAccept.
  ///
  /// In en, this message translates to:
  /// **'Waiting for them to accept'**
  String get waitingForAccept;

  /// No description provided for @cancelRequest.
  ///
  /// In en, this message translates to:
  /// **'Cancel request'**
  String get cancelRequest;

  /// No description provided for @verified.
  ///
  /// In en, this message translates to:
  /// **'Verified'**
  String get verified;

  /// No description provided for @safetyNumberChanged.
  ///
  /// In en, this message translates to:
  /// **'Safety number changed'**
  String get safetyNumberChanged;

  /// No description provided for @sendAMessage.
  ///
  /// In en, this message translates to:
  /// **'Send a message'**
  String get sendAMessage;

  /// No description provided for @setNickname.
  ///
  /// In en, this message translates to:
  /// **'Set nickname…'**
  String get setNickname;

  /// No description provided for @moveToGroup.
  ///
  /// In en, this message translates to:
  /// **'Move to group…'**
  String get moveToGroup;

  /// No description provided for @activeAlerts.
  ///
  /// In en, this message translates to:
  /// **'Active alerts'**
  String get activeAlerts;

  /// No description provided for @allowUrgent.
  ///
  /// In en, this message translates to:
  /// **'Allow urgent messages'**
  String get allowUrgent;

  /// No description provided for @safetyNumber.
  ///
  /// In en, this message translates to:
  /// **'Safety number'**
  String get safetyNumber;

  /// No description provided for @removeContact.
  ///
  /// In en, this message translates to:
  /// **'Remove contact'**
  String get removeContact;

  /// No description provided for @nickname.
  ///
  /// In en, this message translates to:
  /// **'Nickname'**
  String get nickname;

  /// No description provided for @onlyYouSeeThis.
  ///
  /// In en, this message translates to:
  /// **'Only you see this'**
  String get onlyYouSeeThis;

  /// No description provided for @noGroup.
  ///
  /// In en, this message translates to:
  /// **'No group'**
  String get noGroup;

  /// No description provided for @idleAutomatic.
  ///
  /// In en, this message translates to:
  /// **'Idle (automatic)'**
  String get idleAutomatic;

  /// No description provided for @sharePersonalMessage.
  ///
  /// In en, this message translates to:
  /// **'Share a personal message…'**
  String get sharePersonalMessage;

  /// No description provided for @awayPrefix.
  ///
  /// In en, this message translates to:
  /// **'Away: {message}'**
  String awayPrefix(String message);

  /// No description provided for @activeIdleAutomatic.
  ///
  /// In en, this message translates to:
  /// **'Active (idle: automatic)'**
  String get activeIdleAutomatic;

  /// No description provided for @statusInParens.
  ///
  /// In en, this message translates to:
  /// **'({status})'**
  String statusInParens(String status);

  /// No description provided for @images.
  ///
  /// In en, this message translates to:
  /// **'Images'**
  String get images;

  /// No description provided for @awayMessageHint.
  ///
  /// In en, this message translates to:
  /// **'Shown while you are busy, idle or offline'**
  String get awayMessageHint;

  /// No description provided for @changeStatus.
  ///
  /// In en, this message translates to:
  /// **'Change status'**
  String get changeStatus;

  /// No description provided for @awayMessageMenu.
  ///
  /// In en, this message translates to:
  /// **'Away message…'**
  String get awayMessageMenu;

  /// No description provided for @personalMessageMenu.
  ///
  /// In en, this message translates to:
  /// **'Personal message…'**
  String get personalMessageMenu;

  /// No description provided for @nameAndPicture.
  ///
  /// In en, this message translates to:
  /// **'Name and picture…'**
  String get nameAndPicture;

  /// No description provided for @personalMessageHint.
  ///
  /// In en, this message translates to:
  /// **'What\'s on your mind?'**
  String get personalMessageHint;

  /// No description provided for @imageTooLarge.
  ///
  /// In en, this message translates to:
  /// **'Pick an image under 2 MB'**
  String get imageTooLarge;

  /// No description provided for @yourProfile.
  ///
  /// In en, this message translates to:
  /// **'Your profile'**
  String get yourProfile;

  /// No description provided for @changePicture.
  ///
  /// In en, this message translates to:
  /// **'Change picture'**
  String get changePicture;

  /// No description provided for @displayName.
  ///
  /// In en, this message translates to:
  /// **'Display name'**
  String get displayName;

  /// No description provided for @profileEncryptedNote.
  ///
  /// In en, this message translates to:
  /// **'Your profile is end-to-end encrypted: only your contacts can see it.'**
  String get profileEncryptedNote;

  /// No description provided for @inviteLinkNote.
  ///
  /// In en, this message translates to:
  /// **'Works once. Expires {expires}. Whoever uses it can register on your server and is added as your contact.'**
  String inviteLinkNote(String expires);

  /// No description provided for @inviteAccepted.
  ///
  /// In en, this message translates to:
  /// **'Invite accepted'**
  String get inviteAccepted;

  /// No description provided for @requestSent.
  ///
  /// In en, this message translates to:
  /// **'Request sent. They need to accept before you can chat.'**
  String get requestSent;

  /// No description provided for @inviteLink.
  ///
  /// In en, this message translates to:
  /// **'Invite link'**
  String get inviteLink;

  /// No description provided for @inviteLinkHint.
  ///
  /// In en, this message translates to:
  /// **'Paste an msv://invite link you were sent.'**
  String get inviteLinkHint;

  /// No description provided for @addContactIntro.
  ///
  /// In en, this message translates to:
  /// **'Enter their email address, or paste an invite link they sent you.'**
  String get addContactIntro;

  /// No description provided for @emailOrInviteLink.
  ///
  /// In en, this message translates to:
  /// **'Email or invite link'**
  String get emailOrInviteLink;

  /// No description provided for @scanInviteQr.
  ///
  /// In en, this message translates to:
  /// **'Scan invite QR'**
  String get scanInviteQr;

  /// No description provided for @pasteInviteLink.
  ///
  /// In en, this message translates to:
  /// **'Paste invite link'**
  String get pasteInviteLink;

  /// No description provided for @inviteSomeoneNew.
  ///
  /// In en, this message translates to:
  /// **'Invite someone new instead'**
  String get inviteSomeoneNew;

  /// No description provided for @add.
  ///
  /// In en, this message translates to:
  /// **'Add'**
  String get add;

  /// No description provided for @linkCopied.
  ///
  /// In en, this message translates to:
  /// **'Link copied'**
  String get linkCopied;

  /// No description provided for @copyLink.
  ///
  /// In en, this message translates to:
  /// **'Copy link'**
  String get copyLink;

  /// No description provided for @done.
  ///
  /// In en, this message translates to:
  /// **'Done'**
  String get done;

  /// No description provided for @deleteForMeTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete for me?'**
  String get deleteForMeTitle;

  /// No description provided for @deleteForMeBody.
  ///
  /// In en, this message translates to:
  /// **'The message is removed from all your devices. Others still see it.'**
  String get deleteForMeBody;

  /// No description provided for @delete.
  ///
  /// In en, this message translates to:
  /// **'Delete'**
  String get delete;

  /// No description provided for @deleteForEveryoneTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete for everyone?'**
  String get deleteForEveryoneTitle;

  /// No description provided for @deleteForEveryoneBody.
  ///
  /// In en, this message translates to:
  /// **'Everyone in this chat will see \"This message was deleted\".'**
  String get deleteForEveryoneBody;

  /// No description provided for @useInviteTitle.
  ///
  /// In en, this message translates to:
  /// **'Use this invite?'**
  String get useInviteTitle;

  /// No description provided for @addContactAction.
  ///
  /// In en, this message translates to:
  /// **'Add contact'**
  String get addContactAction;

  /// No description provided for @openLinkTitle.
  ///
  /// In en, this message translates to:
  /// **'Open link?'**
  String get openLinkTitle;

  /// No description provided for @disappearingTooltip.
  ///
  /// In en, this message translates to:
  /// **'Disappearing messages: {duration}'**
  String disappearingTooltip(String duration);

  /// No description provided for @groupInfo.
  ///
  /// In en, this message translates to:
  /// **'Group info'**
  String get groupInfo;

  /// No description provided for @chatInfo.
  ///
  /// In en, this message translates to:
  /// **'Chat info'**
  String get chatInfo;

  /// No description provided for @unmute.
  ///
  /// In en, this message translates to:
  /// **'Unmute'**
  String get unmute;

  /// No description provided for @mute.
  ///
  /// In en, this message translates to:
  /// **'Mute'**
  String get mute;

  /// No description provided for @unpin.
  ///
  /// In en, this message translates to:
  /// **'Unpin'**
  String get unpin;

  /// No description provided for @pin.
  ///
  /// In en, this message translates to:
  /// **'Pin'**
  String get pin;

  /// No description provided for @unarchive.
  ///
  /// In en, this message translates to:
  /// **'Unarchive'**
  String get unarchive;

  /// No description provided for @archive.
  ///
  /// In en, this message translates to:
  /// **'Archive'**
  String get archive;

  /// No description provided for @keyChangedBanner.
  ///
  /// In en, this message translates to:
  /// **'{name}\'s safety number changed. This can mean they reinstalled, or that someone is intercepting. Verify before sharing anything sensitive.'**
  String keyChangedBanner(String name);

  /// No description provided for @integrityWarningBanner.
  ///
  /// In en, this message translates to:
  /// **'The server sent inconsistent group-change information. The change was applied, but messages in this group may not reach everyone.'**
  String get integrityWarningBanner;

  /// No description provided for @typingOne.
  ///
  /// In en, this message translates to:
  /// **'{name} is typing…'**
  String typingOne(String name);

  /// No description provided for @typingMany.
  ///
  /// In en, this message translates to:
  /// **'{names} are typing…'**
  String typingMany(String names);

  /// No description provided for @memberCountAdmin.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 member · you are an admin} other{{count} members · you are an admin}}'**
  String memberCountAdmin(int count);

  /// No description provided for @noteToSelfSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Only you · synced to your devices'**
  String get noteToSelfSubtitle;

  /// No description provided for @searchThisChat.
  ///
  /// In en, this message translates to:
  /// **'Search this chat'**
  String get searchThisChat;

  /// No description provided for @noMatches.
  ///
  /// In en, this message translates to:
  /// **'No matches'**
  String get noMatches;

  /// No description provided for @emptyNoteToSelf.
  ///
  /// In en, this message translates to:
  /// **'Notes to self sync to all your devices.'**
  String get emptyNoteToSelf;

  /// No description provided for @emptyChat.
  ///
  /// In en, this message translates to:
  /// **'No messages yet. Say hi!'**
  String get emptyChat;

  /// No description provided for @copied.
  ///
  /// In en, this message translates to:
  /// **'Copied'**
  String get copied;

  /// No description provided for @couldNotOpenLink.
  ///
  /// In en, this message translates to:
  /// **'Couldn\'t open the link'**
  String get couldNotOpenLink;

  /// No description provided for @jumpToDate.
  ///
  /// In en, this message translates to:
  /// **'Jump to date'**
  String get jumpToDate;

  /// No description provided for @conversationUnavailable.
  ///
  /// In en, this message translates to:
  /// **'This conversation is no longer available'**
  String get conversationUnavailable;

  /// No description provided for @sendNudge.
  ///
  /// In en, this message translates to:
  /// **'Send a nudge'**
  String get sendNudge;

  /// No description provided for @searchInChat.
  ///
  /// In en, this message translates to:
  /// **'Search in this chat'**
  String get searchInChat;

  /// No description provided for @chatOptions.
  ///
  /// In en, this message translates to:
  /// **'Chat options'**
  String get chatOptions;

  /// No description provided for @jumpToDateMenu.
  ///
  /// In en, this message translates to:
  /// **'Jump to date…'**
  String get jumpToDateMenu;

  /// No description provided for @markAsUnread.
  ///
  /// In en, this message translates to:
  /// **'Mark as unread'**
  String get markAsUnread;

  /// No description provided for @closeTab.
  ///
  /// In en, this message translates to:
  /// **'Close tab'**
  String get closeTab;

  /// No description provided for @verify.
  ///
  /// In en, this message translates to:
  /// **'Verify'**
  String get verify;

  /// No description provided for @dismiss.
  ///
  /// In en, this message translates to:
  /// **'Dismiss'**
  String get dismiss;

  /// No description provided for @jumpToLatest.
  ///
  /// In en, this message translates to:
  /// **'Jump to latest'**
  String get jumpToLatest;

  /// No description provided for @closeSearch.
  ///
  /// In en, this message translates to:
  /// **'Close search'**
  String get closeSearch;

  /// No description provided for @newMessagesDivider.
  ///
  /// In en, this message translates to:
  /// **'New messages'**
  String get newMessagesDivider;

  /// No description provided for @typingSeveral.
  ///
  /// In en, this message translates to:
  /// **'Several people are typing…'**
  String get typingSeveral;

  /// No description provided for @previewNoteToSelf.
  ///
  /// In en, this message translates to:
  /// **'Notes synced to your devices'**
  String get previewNoteToSelf;

  /// No description provided for @previewSayHi.
  ///
  /// In en, this message translates to:
  /// **'Say hi!'**
  String get previewSayHi;

  /// No description provided for @previewFromMe.
  ///
  /// In en, this message translates to:
  /// **'You: {message}'**
  String previewFromMe(String message);

  /// No description provided for @previewFrom.
  ///
  /// In en, this message translates to:
  /// **'{name}: {message}'**
  String previewFrom(String name, String message);

  /// No description provided for @archivedCount.
  ///
  /// In en, this message translates to:
  /// **'Archived ({count})'**
  String archivedCount(int count);

  /// No description provided for @noArchivedChats.
  ///
  /// In en, this message translates to:
  /// **'No archived chats'**
  String get noArchivedChats;

  /// No description provided for @noConversations.
  ///
  /// In en, this message translates to:
  /// **'No conversations yet'**
  String get noConversations;

  /// No description provided for @archivedChats.
  ///
  /// In en, this message translates to:
  /// **'Archived chats'**
  String get archivedChats;

  /// No description provided for @spoilerHidden.
  ///
  /// In en, this message translates to:
  /// **'Spoiler, tap to reveal'**
  String get spoilerHidden;

  /// No description provided for @youSentNudge.
  ///
  /// In en, this message translates to:
  /// **'You sent a nudge!'**
  String get youSentNudge;

  /// No description provided for @disappearsAt.
  ///
  /// In en, this message translates to:
  /// **'Disappears {time}'**
  String disappearsAt(String time);

  /// No description provided for @editedMarker.
  ///
  /// In en, this message translates to:
  /// **'edited · '**
  String get editedMarker;

  /// No description provided for @urgentMarker.
  ///
  /// In en, this message translates to:
  /// **'Urgent '**
  String get urgentMarker;

  /// No description provided for @messageUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Message unavailable'**
  String get messageUnavailable;

  /// No description provided for @messageDeleted.
  ///
  /// In en, this message translates to:
  /// **'This message was deleted'**
  String get messageDeleted;

  /// No description provided for @messageUnsupported.
  ///
  /// In en, this message translates to:
  /// **'This message needs a newer version of m-s-ven.'**
  String get messageUnsupported;

  /// No description provided for @notSentRetry.
  ///
  /// In en, this message translates to:
  /// **'Not sent · Retry'**
  String get notSentRetry;

  /// No description provided for @reply.
  ///
  /// In en, this message translates to:
  /// **'Reply'**
  String get reply;

  /// No description provided for @edit.
  ///
  /// In en, this message translates to:
  /// **'Edit'**
  String get edit;

  /// No description provided for @editHistory.
  ///
  /// In en, this message translates to:
  /// **'Edit history'**
  String get editHistory;

  /// No description provided for @copyText.
  ///
  /// In en, this message translates to:
  /// **'Copy text'**
  String get copyText;

  /// No description provided for @copyMessageLink.
  ///
  /// In en, this message translates to:
  /// **'Copy link to message'**
  String get copyMessageLink;

  /// No description provided for @retry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get retry;

  /// No description provided for @deleteForMe.
  ///
  /// In en, this message translates to:
  /// **'Delete for me'**
  String get deleteForMe;

  /// No description provided for @deleteForEveryone.
  ///
  /// In en, this message translates to:
  /// **'Delete for everyone'**
  String get deleteForEveryone;

  /// No description provided for @moreReactions.
  ///
  /// In en, this message translates to:
  /// **'More reactions'**
  String get moreReactions;

  /// No description provided for @versionCurrent.
  ///
  /// In en, this message translates to:
  /// **'Current'**
  String get versionCurrent;

  /// No description provided for @versionOriginal.
  ///
  /// In en, this message translates to:
  /// **'Original'**
  String get versionOriginal;

  /// No description provided for @versionEdited.
  ///
  /// In en, this message translates to:
  /// **'Edited'**
  String get versionEdited;

  /// No description provided for @editHistoryFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not load the edit history'**
  String get editHistoryFailed;

  /// No description provided for @noEarlierVersions.
  ///
  /// In en, this message translates to:
  /// **'No earlier versions'**
  String get noEarlierVersions;

  /// No description provided for @emojiSmileys.
  ///
  /// In en, this message translates to:
  /// **'Smileys'**
  String get emojiSmileys;

  /// No description provided for @emojiPeople.
  ///
  /// In en, this message translates to:
  /// **'People'**
  String get emojiPeople;

  /// No description provided for @emojiHearts.
  ///
  /// In en, this message translates to:
  /// **'Hearts'**
  String get emojiHearts;

  /// No description provided for @emojiNature.
  ///
  /// In en, this message translates to:
  /// **'Nature & food'**
  String get emojiNature;

  /// No description provided for @emojiActivities.
  ///
  /// In en, this message translates to:
  /// **'Activities & objects'**
  String get emojiActivities;

  /// No description provided for @emojiClassic.
  ///
  /// In en, this message translates to:
  /// **'Classic'**
  String get emojiClassic;

  /// No description provided for @editingMessage.
  ///
  /// In en, this message translates to:
  /// **'Editing message'**
  String get editingMessage;

  /// No description provided for @replyingTo.
  ///
  /// In en, this message translates to:
  /// **'Replying to {name}: {message}'**
  String replyingTo(String name, String message);

  /// No description provided for @editMessageHint.
  ///
  /// In en, this message translates to:
  /// **'Edit message'**
  String get editMessageHint;

  /// No description provided for @typeMessageHint.
  ///
  /// In en, this message translates to:
  /// **'Type a message'**
  String get typeMessageHint;

  /// No description provided for @saveEdit.
  ///
  /// In en, this message translates to:
  /// **'Save edit'**
  String get saveEdit;

  /// No description provided for @send.
  ///
  /// In en, this message translates to:
  /// **'Send'**
  String get send;

  /// No description provided for @blockedComposer.
  ///
  /// In en, this message translates to:
  /// **'You blocked this contact. Unblock them to send messages.'**
  String get blockedComposer;

  /// No description provided for @urgent.
  ///
  /// In en, this message translates to:
  /// **'Urgent'**
  String get urgent;

  /// No description provided for @silent.
  ///
  /// In en, this message translates to:
  /// **'Silent'**
  String get silent;

  /// No description provided for @emoji.
  ///
  /// In en, this message translates to:
  /// **'Emoji'**
  String get emoji;

  /// No description provided for @giphyPickerTitle.
  ///
  /// In en, this message translates to:
  /// **'Search GIPHY'**
  String get giphyPickerTitle;

  /// No description provided for @giphySearch.
  ///
  /// In en, this message translates to:
  /// **'Search GIFs'**
  String get giphySearch;

  /// No description provided for @giphySearchDisclosure.
  ///
  /// In en, this message translates to:
  /// **'Searching sends your search terms and IP address to GIPHY. Selecting a GIF sends it as a message.'**
  String get giphySearchDisclosure;

  /// No description provided for @giphyNoResults.
  ///
  /// In en, this message translates to:
  /// **'No GIFs found.'**
  String get giphyNoResults;

  /// No description provided for @giphySearchFailed.
  ///
  /// In en, this message translates to:
  /// **'GIPHY search failed. Try again.'**
  String get giphySearchFailed;

  /// No description provided for @giphyMediaLabel.
  ///
  /// In en, this message translates to:
  /// **'GIPHY GIF'**
  String get giphyMediaLabel;

  /// No description provided for @giphyLoad.
  ///
  /// In en, this message translates to:
  /// **'Load GIF'**
  String get giphyLoad;

  /// No description provided for @giphyLoadDisclosure.
  ///
  /// In en, this message translates to:
  /// **'Loading shares your IP address and which GIF you view with GIPHY.'**
  String get giphyLoadDisclosure;

  /// No description provided for @giphyLoadFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not load the GIF.'**
  String get giphyLoadFailed;

  /// No description provided for @giphyUnavailable.
  ///
  /// In en, this message translates to:
  /// **'GIPHY GIF unavailable'**
  String get giphyUnavailable;

  /// No description provided for @sendOptions.
  ///
  /// In en, this message translates to:
  /// **'Send options'**
  String get sendOptions;

  /// No description provided for @urgentOption.
  ///
  /// In en, this message translates to:
  /// **'Urgent (breaks through Busy if allowed)'**
  String get urgentOption;

  /// No description provided for @silentOption.
  ///
  /// In en, this message translates to:
  /// **'Silent (no notification)'**
  String get silentOption;

  /// No description provided for @removeDeviceTitle.
  ///
  /// In en, this message translates to:
  /// **'Remove {name}?'**
  String removeDeviceTitle(String name);

  /// No description provided for @removeDeviceBody.
  ///
  /// In en, this message translates to:
  /// **'It is signed out, removed from all your chats and can no longer read new messages.'**
  String get removeDeviceBody;

  /// No description provided for @deviceRemoved.
  ///
  /// In en, this message translates to:
  /// **'{name} removed'**
  String deviceRemoved(String name);

  /// No description provided for @devicesIntro.
  ///
  /// In en, this message translates to:
  /// **'Every device is equal: each one has its own keys and can link or remove the others. You can have up to {max}.'**
  String devicesIntro(int max);

  /// No description provided for @thisDeviceName.
  ///
  /// In en, this message translates to:
  /// **'{name} (this device)'**
  String thisDeviceName(String name);

  /// No description provided for @deviceLinkedAt.
  ///
  /// In en, this message translates to:
  /// **'Linked {time}'**
  String deviceLinkedAt(String time);

  /// No description provided for @deviceLastActive.
  ///
  /// In en, this message translates to:
  /// **'last active {time}'**
  String deviceLastActive(String time);

  /// No description provided for @removeDeviceTooltip.
  ///
  /// In en, this message translates to:
  /// **'Remove {name}'**
  String removeDeviceTooltip(String name);

  /// No description provided for @newDeviceCodeHint.
  ///
  /// In en, this message translates to:
  /// **'On the new device choose \"Link this device\", show its QR code and copy the code, then paste it here.'**
  String get newDeviceCodeHint;

  /// No description provided for @linkNewDeviceIntro.
  ///
  /// In en, this message translates to:
  /// **'On the new device, install m-s-ven and choose \"Link this device to my account\". Then either:'**
  String get linkNewDeviceIntro;

  /// No description provided for @scanNewDeviceCode.
  ///
  /// In en, this message translates to:
  /// **'Scan the code on the new device'**
  String get scanNewDeviceCode;

  /// No description provided for @pasteNewDeviceCode.
  ///
  /// In en, this message translates to:
  /// **'Paste the new device\'s code'**
  String get pasteNewDeviceCode;

  /// No description provided for @linkDeviceWarning.
  ///
  /// In en, this message translates to:
  /// **'Only link devices you own. A linked device can read all new messages and act as you.'**
  String get linkDeviceWarning;

  /// No description provided for @linkNewDevice.
  ///
  /// In en, this message translates to:
  /// **'Link a new device'**
  String get linkNewDevice;

  /// No description provided for @newDeviceCode.
  ///
  /// In en, this message translates to:
  /// **'New device\'s code'**
  String get newDeviceCode;

  /// No description provided for @connecting.
  ///
  /// In en, this message translates to:
  /// **'Connecting…'**
  String get connecting;

  /// No description provided for @deviceLinked.
  ///
  /// In en, this message translates to:
  /// **'Device linked. It will catch up on your contacts and chats.'**
  String get deviceLinked;

  /// No description provided for @showCodeForNewDevice.
  ///
  /// In en, this message translates to:
  /// **'Show a code for the new device to scan'**
  String get showCodeForNewDevice;

  /// No description provided for @scanThisWithNewDevice.
  ///
  /// In en, this message translates to:
  /// **'Scan this with the new device\n(or copy the code and paste it there)'**
  String get scanThisWithNewDevice;

  /// No description provided for @pasteCodeHint.
  ///
  /// In en, this message translates to:
  /// **'On the other device choose \"Copy code\" under its QR code, then paste it here.'**
  String get pasteCodeHint;

  /// No description provided for @qrCode.
  ///
  /// In en, this message translates to:
  /// **'QR code'**
  String get qrCode;

  /// No description provided for @code.
  ///
  /// In en, this message translates to:
  /// **'Code'**
  String get code;

  /// No description provided for @paste.
  ///
  /// In en, this message translates to:
  /// **'Paste'**
  String get paste;

  /// No description provided for @continueAction.
  ///
  /// In en, this message translates to:
  /// **'Continue'**
  String get continueAction;

  /// No description provided for @pasteInstead.
  ///
  /// In en, this message translates to:
  /// **'Paste instead'**
  String get pasteInstead;

  /// No description provided for @copyCode.
  ///
  /// In en, this message translates to:
  /// **'Copy code'**
  String get copyCode;

  /// No description provided for @codeCopied.
  ///
  /// In en, this message translates to:
  /// **'Code copied'**
  String get codeCopied;

  /// No description provided for @revokedBody.
  ///
  /// In en, this message translates to:
  /// **'One of your other devices removed this one, so it can no longer send or receive messages. The messages, contacts and keys stored here can\'t be used any more.'**
  String get revokedBody;

  /// No description provided for @revokedHint.
  ///
  /// In en, this message translates to:
  /// **'Remove the local data to start over: then you can link this device to your account again or create a new account. Your other devices are not affected.'**
  String get revokedHint;

  /// No description provided for @revokedTitle.
  ///
  /// In en, this message translates to:
  /// **'This device was removed from your account'**
  String get revokedTitle;

  /// No description provided for @removeLocalData.
  ///
  /// In en, this message translates to:
  /// **'Remove local data'**
  String get removeLocalData;

  /// No description provided for @theirSafetyNumberHint.
  ///
  /// In en, this message translates to:
  /// **'Paste the code from their safety-number screen (\"Copy code\"), or the 60 digits.'**
  String get theirSafetyNumberHint;

  /// No description provided for @markVerifiedBody.
  ///
  /// In en, this message translates to:
  /// **'Mark {name} as verified?'**
  String markVerifiedBody(String name);

  /// No description provided for @numbersDontMatchBody.
  ///
  /// In en, this message translates to:
  /// **'Make sure you are comparing with the right person. If they recently reinstalled, their number changes.'**
  String get numbersDontMatchBody;

  /// No description provided for @safetyNumberTitle.
  ///
  /// In en, this message translates to:
  /// **'Safety number · {name}'**
  String safetyNumberTitle(String name);

  /// No description provided for @safetyNumberChangedCard.
  ///
  /// In en, this message translates to:
  /// **'{name}\'s safety number changed. Compare it again, in person or over a call, before trusting the chat.'**
  String safetyNumberChangedCard(String name);

  /// No description provided for @safetyNumberExplainer.
  ///
  /// In en, this message translates to:
  /// **'If these numbers match on both phones or computers, your chat with {name} is end-to-end encrypted with nobody in between.'**
  String safetyNumberExplainer(String name);

  /// No description provided for @scanTheirCode.
  ///
  /// In en, this message translates to:
  /// **'Scan their code'**
  String get scanTheirCode;

  /// No description provided for @compareTheirCode.
  ///
  /// In en, this message translates to:
  /// **'Compare with their code'**
  String get compareTheirCode;

  /// No description provided for @theirSafetyNumber.
  ///
  /// In en, this message translates to:
  /// **'Their safety number'**
  String get theirSafetyNumber;

  /// No description provided for @numbersMatch.
  ///
  /// In en, this message translates to:
  /// **'Numbers match'**
  String get numbersMatch;

  /// No description provided for @markVerified.
  ///
  /// In en, this message translates to:
  /// **'Mark verified'**
  String get markVerified;

  /// No description provided for @numbersDontMatch.
  ///
  /// In en, this message translates to:
  /// **'Numbers don\'t match'**
  String get numbersDontMatch;

  /// No description provided for @safetyNumberQr.
  ///
  /// In en, this message translates to:
  /// **'Safety number QR code'**
  String get safetyNumberQr;

  /// No description provided for @verifiedSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Shows a check next to their name'**
  String get verifiedSubtitle;

  /// No description provided for @disappearingExplainer.
  ///
  /// In en, this message translates to:
  /// **'New messages are deleted from every device after this long. Applies to everyone in the chat.'**
  String get disappearingExplainer;

  /// No description provided for @groupName.
  ///
  /// In en, this message translates to:
  /// **'Group name'**
  String get groupName;

  /// No description provided for @safetyChangedVerifyAgain.
  ///
  /// In en, this message translates to:
  /// **'Changed — verify again'**
  String get safetyChangedVerifyAgain;

  /// No description provided for @notVerified.
  ///
  /// In en, this message translates to:
  /// **'Not verified'**
  String get notVerified;

  /// No description provided for @membersSection.
  ///
  /// In en, this message translates to:
  /// **'Members ({count})'**
  String membersSection(int count);

  /// No description provided for @clearHistoryTitle.
  ///
  /// In en, this message translates to:
  /// **'Clear history?'**
  String get clearHistoryTitle;

  /// No description provided for @clearHistoryBody.
  ///
  /// In en, this message translates to:
  /// **'Removes all messages in this chat from your devices.'**
  String get clearHistoryBody;

  /// No description provided for @leaveGroup.
  ///
  /// In en, this message translates to:
  /// **'Leave group'**
  String get leaveGroup;

  /// No description provided for @leaveGroupTitle.
  ///
  /// In en, this message translates to:
  /// **'Leave {name}?'**
  String leaveGroupTitle(String name);

  /// No description provided for @leaveGroupAdminNote.
  ///
  /// In en, this message translates to:
  /// **'If you\'re the last admin, the longest-standing member becomes admin.'**
  String get leaveGroupAdminNote;

  /// No description provided for @leave.
  ///
  /// In en, this message translates to:
  /// **'Leave'**
  String get leave;

  /// No description provided for @nameYou.
  ///
  /// In en, this message translates to:
  /// **'{name} (you)'**
  String nameYou(String name);

  /// No description provided for @memberOptionsFor.
  ///
  /// In en, this message translates to:
  /// **'Member options for {name}'**
  String memberOptionsFor(String name);

  /// No description provided for @removeMemberTitle.
  ///
  /// In en, this message translates to:
  /// **'Remove {name} from {group}?'**
  String removeMemberTitle(String name, String group);

  /// No description provided for @removeAsAdmin.
  ///
  /// In en, this message translates to:
  /// **'Remove as admin'**
  String get removeAsAdmin;

  /// No description provided for @makeAdmin.
  ///
  /// In en, this message translates to:
  /// **'Make admin'**
  String get makeAdmin;

  /// No description provided for @disappearingMessages.
  ///
  /// In en, this message translates to:
  /// **'Disappearing messages'**
  String get disappearingMessages;

  /// No description provided for @conversationGone.
  ///
  /// In en, this message translates to:
  /// **'Conversation gone'**
  String get conversationGone;

  /// No description provided for @muteNotifications.
  ///
  /// In en, this message translates to:
  /// **'Mute notifications'**
  String get muteNotifications;

  /// No description provided for @pinToTop.
  ///
  /// In en, this message translates to:
  /// **'Pin to top'**
  String get pinToTop;

  /// No description provided for @archived.
  ///
  /// In en, this message translates to:
  /// **'Archived'**
  String get archived;

  /// No description provided for @contactOptions.
  ///
  /// In en, this message translates to:
  /// **'Contact options'**
  String get contactOptions;

  /// No description provided for @addMembers.
  ///
  /// In en, this message translates to:
  /// **'Add members'**
  String get addMembers;

  /// No description provided for @groupAdmissionWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting for guardian approval'**
  String get groupAdmissionWaiting;

  /// No description provided for @groupAdmissionWaitingBody.
  ///
  /// In en, this message translates to:
  /// **'Messages may stay queued until this add is resolved. Ask the guardian to review the request, or stop this device from trying to add these members.'**
  String get groupAdmissionWaitingBody;

  /// No description provided for @groupAdmissionChecking.
  ///
  /// In en, this message translates to:
  /// **'Checking guardian approval'**
  String get groupAdmissionChecking;

  /// No description provided for @groupAdmissionCheckingBody.
  ///
  /// In en, this message translates to:
  /// **'This device will continue checking when connected. Messages may stay queued until the add is resolved.'**
  String get groupAdmissionCheckingBody;

  /// No description provided for @groupAdmissionDenied.
  ///
  /// In en, this message translates to:
  /// **'Guardian declined the member add'**
  String get groupAdmissionDenied;

  /// No description provided for @groupAdmissionDeniedBody.
  ///
  /// In en, this message translates to:
  /// **'This add did not take effect. Check with the guardian before asking to add these members again.'**
  String get groupAdmissionDeniedBody;

  /// No description provided for @groupAdmissionExpired.
  ///
  /// In en, this message translates to:
  /// **'Stopped waiting for guardian approval'**
  String get groupAdmissionExpired;

  /// No description provided for @groupAdmissionExpiredBody.
  ///
  /// In en, this message translates to:
  /// **'This device timed out waiting for approval. To try again, choose Add members.'**
  String get groupAdmissionExpiredBody;

  /// No description provided for @groupAdmissionFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not complete the member add'**
  String get groupAdmissionFailed;

  /// No description provided for @groupAdmissionFailedBody.
  ///
  /// In en, this message translates to:
  /// **'The group or the selected accounts may have changed. Review the members before trying again.'**
  String get groupAdmissionFailedBody;

  /// No description provided for @groupAdmissionStop.
  ///
  /// In en, this message translates to:
  /// **'Stop waiting'**
  String get groupAdmissionStop;

  /// No description provided for @groupAdmissionStopBody.
  ///
  /// In en, this message translates to:
  /// **'This stops the queued add on this device. It does not withdraw the request from the guardian\'s approval list.'**
  String get groupAdmissionStopBody;

  /// No description provided for @clearHistory.
  ///
  /// In en, this message translates to:
  /// **'Clear history on my devices'**
  String get clearHistory;

  /// No description provided for @admin.
  ///
  /// In en, this message translates to:
  /// **'Admin'**
  String get admin;

  /// No description provided for @notInContacts.
  ///
  /// In en, this message translates to:
  /// **'Not in your contacts'**
  String get notInContacts;

  /// No description provided for @removeFromGroup.
  ///
  /// In en, this message translates to:
  /// **'Remove from group'**
  String get removeFromGroup;

  /// No description provided for @groupNameHelper.
  ///
  /// In en, this message translates to:
  /// **'Only members can see the name. You will be an admin.'**
  String get groupNameHelper;

  /// No description provided for @membersSelected.
  ///
  /// In en, this message translates to:
  /// **'Members ({count} selected)'**
  String membersSelected(int count);

  /// No description provided for @addContactsFirst.
  ///
  /// In en, this message translates to:
  /// **'Add some contacts first.'**
  String get addContactsFirst;

  /// No description provided for @newGroup.
  ///
  /// In en, this message translates to:
  /// **'New group'**
  String get newGroup;

  /// No description provided for @create.
  ///
  /// In en, this message translates to:
  /// **'Create'**
  String get create;

  /// No description provided for @everyoneAlreadyHere.
  ///
  /// In en, this message translates to:
  /// **'Everyone in your list is already here.'**
  String get everyoneAlreadyHere;

  /// No description provided for @deviceNameAndroid.
  ///
  /// In en, this message translates to:
  /// **'Android phone'**
  String get deviceNameAndroid;

  /// No description provided for @deviceNameWindows.
  ///
  /// In en, this message translates to:
  /// **'Windows PC'**
  String get deviceNameWindows;

  /// No description provided for @deviceNameMac.
  ///
  /// In en, this message translates to:
  /// **'Mac'**
  String get deviceNameMac;

  /// No description provided for @deviceNameLinux.
  ///
  /// In en, this message translates to:
  /// **'Linux desktop'**
  String get deviceNameLinux;

  /// No description provided for @deviceNameOther.
  ///
  /// In en, this message translates to:
  /// **'This device'**
  String get deviceNameOther;

  /// No description provided for @registrationByInvite.
  ///
  /// In en, this message translates to:
  /// **'Registration is by invite. Ask whoever runs your server for an invite code or link.'**
  String get registrationByInvite;

  /// No description provided for @inviteCodeOrLink.
  ///
  /// In en, this message translates to:
  /// **'Invite code or link'**
  String get inviteCodeOrLink;

  /// No description provided for @inviteCodeHelper.
  ///
  /// In en, this message translates to:
  /// **'Pasting an msv://invite link fills in the server too'**
  String get inviteCodeHelper;

  /// No description provided for @server.
  ///
  /// In en, this message translates to:
  /// **'Server'**
  String get server;

  /// No description provided for @deviceNameLabel.
  ///
  /// In en, this message translates to:
  /// **'Name for this device'**
  String get deviceNameLabel;

  /// No description provided for @hidePassword.
  ///
  /// In en, this message translates to:
  /// **'Hide password'**
  String get hidePassword;

  /// No description provided for @showPassword.
  ///
  /// In en, this message translates to:
  /// **'Show password'**
  String get showPassword;

  /// No description provided for @codeFromOtherDeviceHint.
  ///
  /// In en, this message translates to:
  /// **'On a device that is already signed in, open Devices → Link a new device → Show a code, then copy the code and paste it here.'**
  String get codeFromOtherDeviceHint;

  /// No description provided for @linkThisDeviceIntro.
  ///
  /// In en, this message translates to:
  /// **'Every device is equal. Link this one from a device that is already signed in: open Devices → Link a new device there.'**
  String get linkThisDeviceIntro;

  /// No description provided for @scanOtherDeviceCode.
  ///
  /// In en, this message translates to:
  /// **'Scan the other device\'s code'**
  String get scanOtherDeviceCode;

  /// No description provided for @pasteOtherDeviceCode.
  ///
  /// In en, this message translates to:
  /// **'Paste the other device\'s code'**
  String get pasteOtherDeviceCode;

  /// No description provided for @scanThisWithSignedInDevice.
  ///
  /// In en, this message translates to:
  /// **'Scan this with your signed-in device\n(or copy the code and paste it there)'**
  String get scanThisWithSignedInDevice;

  /// No description provided for @tagline.
  ///
  /// In en, this message translates to:
  /// **'Your buddy list, end-to-end encrypted.'**
  String get tagline;

  /// No description provided for @createAnAccount.
  ///
  /// In en, this message translates to:
  /// **'Create an account'**
  String get createAnAccount;

  /// No description provided for @linkThisDeviceToAccount.
  ///
  /// In en, this message translates to:
  /// **'Link this device to my account'**
  String get linkThisDeviceToAccount;

  /// No description provided for @required.
  ///
  /// In en, this message translates to:
  /// **'Required'**
  String get required;

  /// No description provided for @useWssAddress.
  ///
  /// In en, this message translates to:
  /// **'Use a wss:// address'**
  String get useWssAddress;

  /// No description provided for @enterYourEmail.
  ///
  /// In en, this message translates to:
  /// **'Enter your email'**
  String get enterYourEmail;

  /// No description provided for @password.
  ///
  /// In en, this message translates to:
  /// **'Password'**
  String get password;

  /// No description provided for @atLeast8Chars.
  ///
  /// In en, this message translates to:
  /// **'At least 8 characters'**
  String get atLeast8Chars;

  /// No description provided for @createAccount.
  ///
  /// In en, this message translates to:
  /// **'Create account'**
  String get createAccount;

  /// No description provided for @enterServerFirst.
  ///
  /// In en, this message translates to:
  /// **'Enter your server address first'**
  String get enterServerFirst;

  /// No description provided for @codeFromOtherDevice.
  ///
  /// In en, this message translates to:
  /// **'Code from your other device'**
  String get codeFromOtherDevice;

  /// No description provided for @waitingForOtherDevice.
  ///
  /// In en, this message translates to:
  /// **'Waiting for your other device…'**
  String get waitingForOtherDevice;

  /// No description provided for @linkThisDevice.
  ///
  /// In en, this message translates to:
  /// **'Link this device'**
  String get linkThisDevice;

  /// No description provided for @showQrToScan.
  ///
  /// In en, this message translates to:
  /// **'Show a QR code to scan'**
  String get showQrToScan;

  /// No description provided for @startupNoCoreTitle.
  ///
  /// In en, this message translates to:
  /// **'Couldn\'t load the msv core library'**
  String get startupNoCoreTitle;

  /// No description provided for @startupNoCoreDetail.
  ///
  /// In en, this message translates to:
  /// **'The native library (msv_bridge) failed to load: {error}'**
  String startupNoCoreDetail(String error);

  /// No description provided for @startupHintDemo.
  ///
  /// In en, this message translates to:
  /// **'Run with --demo to try the app without it.'**
  String get startupHintDemo;

  /// No description provided for @startupOpenFailedTitle.
  ///
  /// In en, this message translates to:
  /// **'Couldn\'t open your messages'**
  String get startupOpenFailedTitle;

  /// No description provided for @startupDataDir.
  ///
  /// In en, this message translates to:
  /// **'Data: {path}'**
  String startupDataDir(String path);

  /// No description provided for @startupNoKeystoreTitle.
  ///
  /// In en, this message translates to:
  /// **'No system keystore available'**
  String get startupNoKeystoreTitle;

  /// No description provided for @startupNoKeystore.
  ///
  /// In en, this message translates to:
  /// **'msv keeps the key of its encrypted database in the system keystore and won\'t store it in plain text.'**
  String get startupNoKeystore;

  /// No description provided for @startupDetails.
  ///
  /// In en, this message translates to:
  /// **'Details: {details}'**
  String startupDetails(String details);

  /// No description provided for @startupKeyDamagedTitle.
  ///
  /// In en, this message translates to:
  /// **'The database key is damaged'**
  String get startupKeyDamagedTitle;

  /// No description provided for @startupKeyInvalid.
  ///
  /// In en, this message translates to:
  /// **'The keystore entry \"{name}\" is not a valid key.'**
  String startupKeyInvalid(String name);

  /// No description provided for @startupKeyWrongLength.
  ///
  /// In en, this message translates to:
  /// **'The keystore entry \"{name}\" has {length} bytes instead of 32.'**
  String startupKeyWrongLength(String name, int length);

  /// No description provided for @startupKeyMissingTitle.
  ///
  /// In en, this message translates to:
  /// **'The database key is missing'**
  String get startupKeyMissingTitle;

  /// No description provided for @startupKeyMissing.
  ///
  /// In en, this message translates to:
  /// **'There is a database in {path}, but its key is not in the system keystore any more, so it cannot be opened. Restore the keystore, or move the folder away to start over.'**
  String startupKeyMissing(String path);

  /// No description provided for @startupKeyStoreFailedTitle.
  ///
  /// In en, this message translates to:
  /// **'Couldn\'t store the database key'**
  String get startupKeyStoreFailedTitle;

  /// No description provided for @startupHintLinuxKeystore.
  ///
  /// In en, this message translates to:
  /// **'Start a Secret Service provider (GNOME Keyring or KWallet) and unlock it, or run with --demo.'**
  String get startupHintLinuxKeystore;

  /// No description provided for @deviceKindDesktop.
  ///
  /// In en, this message translates to:
  /// **'Desktop'**
  String get deviceKindDesktop;

  /// No description provided for @deviceKindPhone.
  ///
  /// In en, this message translates to:
  /// **'Phone'**
  String get deviceKindPhone;

  /// No description provided for @deviceKindBot.
  ///
  /// In en, this message translates to:
  /// **'Bot'**
  String get deviceKindBot;

  /// No description provided for @unreadOverflow.
  ///
  /// In en, this message translates to:
  /// **'99+'**
  String get unreadOverflow;

  /// No description provided for @more.
  ///
  /// In en, this message translates to:
  /// **'More'**
  String get more;

  /// No description provided for @simulateMenu.
  ///
  /// In en, this message translates to:
  /// **'Simulate…'**
  String get simulateMenu;

  /// No description provided for @searchMessages.
  ///
  /// In en, this message translates to:
  /// **'Search messages'**
  String get searchMessages;

  /// No description provided for @pickABuddy.
  ///
  /// In en, this message translates to:
  /// **'Pick a buddy to start chatting'**
  String get pickABuddy;

  /// No description provided for @tabsHint.
  ///
  /// In en, this message translates to:
  /// **'Conversations open here as tabs.'**
  String get tabsHint;

  /// No description provided for @chats.
  ///
  /// In en, this message translates to:
  /// **'Chats'**
  String get chats;

  /// No description provided for @themeSystem.
  ///
  /// In en, this message translates to:
  /// **'System'**
  String get themeSystem;

  /// No description provided for @themeLight.
  ///
  /// In en, this message translates to:
  /// **'Light'**
  String get themeLight;

  /// No description provided for @themeDark.
  ///
  /// In en, this message translates to:
  /// **'Dark'**
  String get themeDark;

  /// No description provided for @settingsAccessibilityNote.
  ///
  /// In en, this message translates to:
  /// **'Text size and reduced motion follow your system settings'**
  String get settingsAccessibilityNote;
}

class _AppLocalizationsDelegate
    extends LocalizationsDelegate<AppLocalizations> {
  const _AppLocalizationsDelegate();

  @override
  Future<AppLocalizations> load(Locale locale) {
    return SynchronousFuture<AppLocalizations>(lookupAppLocalizations(locale));
  }

  @override
  bool isSupported(Locale locale) =>
      <String>['en'].contains(locale.languageCode);

  @override
  bool shouldReload(_AppLocalizationsDelegate old) => false;
}

AppLocalizations lookupAppLocalizations(Locale locale) {
  // Lookup logic when only language code is specified.
  switch (locale.languageCode) {
    case 'en':
      return AppLocalizationsEn();
  }

  throw FlutterError(
    'AppLocalizations.delegate failed to load unsupported locale "$locale". This is likely '
    'an issue with the localizations generation tool. Please file an issue '
    'on GitHub with a reproducible sample app and the gen-l10n configuration '
    'that was used.',
  );
}
