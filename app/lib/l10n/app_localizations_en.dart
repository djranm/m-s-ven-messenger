// ignore_for_file: deprecated_member_use

// ignore: unused_import
import 'package:intl/intl.dart' as intl;

import 'app_localizations.dart';

// ignore_for_file: type=lint

/// The translations for English (`en`).
class AppLocalizationsEn extends AppLocalizations {
  AppLocalizationsEn([String locale = 'en']) : super(locale);

  @override
  String get deviceDesktop => 'desktop';

  @override
  String get devicePhone => 'phone';

  @override
  String get deviceBot => 'bot';

  @override
  String get presenceBot => 'Bot';

  @override
  String get presenceOffline => 'Offline';

  @override
  String get lastSeenToday => 'Last seen today';

  @override
  String get lastSeenThisWeek => 'Last seen this week';

  @override
  String presenceWithLastSeen(String presence, String lastSeen) {
    return '$presence — $lastSeen';
  }

  @override
  String get presenceBusy => 'Busy';

  @override
  String get presenceActive => 'Active';

  @override
  String get presenceIdle => 'Idle';

  @override
  String presenceBusyOn(String device) {
    return 'Busy · $device';
  }

  @override
  String presenceActiveOn(String device) {
    return 'Active on $device';
  }

  @override
  String presenceIdleOn(String device) {
    return 'Idle · $device';
  }

  @override
  String get yesterday => 'Yesterday';

  @override
  String get today => 'Today';

  @override
  String get disappearingOff => 'Off';

  @override
  String durationWeeks(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count weeks',
      one: '1 week',
    );
    return '$_temp0';
  }

  @override
  String durationDays(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count days',
      one: '1 day',
    );
    return '$_temp0';
  }

  @override
  String durationHours(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count hours',
      one: '1 hour',
    );
    return '$_temp0';
  }

  @override
  String durationMinutes(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count minutes',
      one: '1 minute',
    );
    return '$_temp0';
  }

  @override
  String durationSeconds(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count seconds',
      one: '1 second',
    );
    return '$_temp0';
  }

  @override
  String get statusQueued => 'Queued';

  @override
  String get statusSent => 'Sent';

  @override
  String get statusDelivered => 'Delivered';

  @override
  String get statusRead => 'Read';

  @override
  String get statusFailed => 'Failed';

  @override
  String eventMemberAdded(String by, String who) {
    return '$by added $who';
  }

  @override
  String eventMemberRemoved(String by, String who) {
    return '$by removed $who';
  }

  @override
  String eventMemberLeft(String who) {
    return '$who left';
  }

  @override
  String eventRenamed(String by, String name) {
    return '$by renamed the group to \"$name\"';
  }

  @override
  String eventDeviceAdded(String who, String device) {
    return '$who added a $device';
  }

  @override
  String eventKeyChanged(String who) {
    return '$who\'s safety number changed';
  }

  @override
  String eventDisappearingOff(String by) {
    return '$by turned off disappearing messages';
  }

  @override
  String eventDisappearingSet(String by, String duration) {
    return '$by set messages to disappear after $duration';
  }

  @override
  String eventAdminMade(String by, String who) {
    return '$by made $who an admin';
  }

  @override
  String eventAdminRemoved(String by, String who) {
    return '$by removed $who as admin';
  }

  @override
  String eventAvatarChanged(String by) {
    return '$by changed the group picture';
  }

  @override
  String get previewDeleted => 'Message deleted';

  @override
  String previewNudge(String name) {
    return '$name sent a nudge!';
  }

  @override
  String get previewUnsupported => 'Unsupported message (update m-s-ven)';

  @override
  String get appName => 'm-s-ven';

  @override
  String get open => 'Open';

  @override
  String nudgeReceived(String name) {
    return '$name sent you a nudge!';
  }

  @override
  String get you => 'You';

  @override
  String get someone => 'Someone';

  @override
  String activeAlertTitle(String name, String device) {
    return '$name is now active on $device';
  }

  @override
  String safetyNumberChangedTitle(String name) {
    return '$name\'s safety number changed';
  }

  @override
  String get safetyNumberChangedBody =>
      'Verify it before sharing anything sensitive.';

  @override
  String get notifyReply => 'Reply';

  @override
  String get notifySend => 'Send';

  @override
  String get notifyMarkRead => 'Mark as read';

  @override
  String get notifyChannelUrgent => 'Urgent messages';

  @override
  String get notifyChannelMessages => 'Messages';

  @override
  String get notifyReplyHint => 'Reply…';

  @override
  String get trayShow => 'Show m-s-ven';

  @override
  String get trayBusy => 'Busy';

  @override
  String get trayQuit => 'Quit';

  @override
  String trayTooltip(String status) {
    return 'm-s-ven · $status';
  }

  @override
  String trayTooltipUnread(String status, int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'm-s-ven · $status · $count unread',
      one: 'm-s-ven · $status · 1 unread',
    );
    return '$_temp0';
  }

  @override
  String chatsWithUnread(int count) {
    return 'Chats ($count)';
  }

  @override
  String offlineRetrying(int seconds) {
    String _temp0 = intl.Intl.pluralLogic(
      seconds,
      locale: localeName,
      other: 'Offline · retrying in $seconds s',
      one: 'Offline · retrying in 1 s',
    );
    return '$_temp0';
  }

  @override
  String get cancel => 'Cancel';

  @override
  String get save => 'Save';

  @override
  String get ok => 'OK';

  @override
  String get quit => 'Quit';

  @override
  String get routingMessageUnavailable =>
      'That message isn\'t available on this device';

  @override
  String get skinModern => 'Modern';

  @override
  String get skinClassic => 'Classic';

  @override
  String aboutVersion(String version) {
    return 'm-s-ven $version';
  }

  @override
  String get aboutLicense =>
      'GNU AGPL-3.0. Sounds and tray icons are generated by tool/gen_assets.dart (no third-party assets).';

  @override
  String get urgentAllowlistIntro =>
      'Messages these people mark as urgent alert you even while you are Busy or have muted the chat.';

  @override
  String urgentAllowedSummary(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count contacts',
      one: '1 contact',
      zero: 'Nobody',
    );
    return '$_temp0';
  }

  @override
  String get emailChanged => 'Email changed';

  @override
  String get settings => 'Settings';

  @override
  String get personalMessage => 'Personal message';

  @override
  String get notSet => 'Not set';

  @override
  String get awayMessage => 'Away message';

  @override
  String get busySubtitle => 'Silences alerts; contacts see you as Busy';

  @override
  String get sectionAccount => 'Account';

  @override
  String get email => 'Email';

  @override
  String get change => 'Change';

  @override
  String get devices => 'Devices';

  @override
  String get devicesSubtitle => 'Link or remove devices';

  @override
  String get createInviteLink => 'Create an invite link';

  @override
  String get createInviteLinkSubtitle =>
      'Invite a friend to your server and your buddy list';

  @override
  String get sectionPrivacy => 'Privacy';

  @override
  String get lastSeenSharing => 'Share last seen';

  @override
  String get lastSeenSharingHint =>
      'Only accepted contacts who also share can see ‘today’ or ‘this week’. Off by default.';

  @override
  String get readReceipts => 'Read receipts';

  @override
  String get reciprocalSettingHint => 'If off, you won\'t see others\' either';

  @override
  String get typingIndicators => 'Typing indicators';

  @override
  String get discoverable => 'Discoverable by email';

  @override
  String get discoverableSubtitle =>
      'People who know your email can send you a contact request';

  @override
  String get urgentAllowedFrom => 'Urgent messages allowed from';

  @override
  String get sectionAlerts => 'Alerts';

  @override
  String get acceptNudges => 'Accept nudges';

  @override
  String get acceptNudgesSubtitle => 'Shakes the window and plays a buzz';

  @override
  String get sounds => 'Sounds';

  @override
  String get soundsSubtitle => 'Sign-in alert, new message and nudge';

  @override
  String get soundSignIn => 'Sign-in';

  @override
  String get soundMessage => 'Message';

  @override
  String get soundNudge => 'Nudge';

  @override
  String get sectionAppearance => 'Appearance';

  @override
  String get theme => 'Theme';

  @override
  String get skin => 'Skin';

  @override
  String get emoticonsSetting => 'Show text emoticons as emoji';

  @override
  String get emoticonsSettingSubtitle => ':) becomes 🙂, (y) becomes 👍';

  @override
  String get enterSends => 'Enter sends';

  @override
  String get enterSendsSubtitle => 'Shift+Enter for a new line';

  @override
  String get sectionDesktop => 'Desktop';

  @override
  String get closeToTray => 'Keep running in the tray when closed';

  @override
  String get sectionAbout => 'About';

  @override
  String get demoMode => 'Demo mode: simulate events';

  @override
  String get demoModeSubtitle => 'Running against the in-memory fake core';

  @override
  String get changeEmail => 'Change email';

  @override
  String get newEmail => 'New email';

  @override
  String get currentPassword => 'Current password';

  @override
  String get urgentMessages => 'Urgent messages';

  @override
  String get simulateTitle => 'Simulate';

  @override
  String get simulateTip =>
      'Tip: send a message containing #fail to see a failed message.';

  @override
  String get searchHint => 'Search messages, buddies, or paste a message link';

  @override
  String get searchNothingFound => 'Nothing found on this device';

  @override
  String get searchPrivacyNote =>
      'Search runs on this device only. Your server never sees your messages.';

  @override
  String memberCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count members',
      one: '1 member',
    );
    return '$_temp0';
  }

  @override
  String searchMessagesSection(int count) {
    return 'Messages ($count)';
  }

  @override
  String get chat => 'Chat';

  @override
  String get clear => 'Clear';

  @override
  String get openMessageLink => 'Open message link';

  @override
  String get buddies => 'Buddies';

  @override
  String get groups => 'Groups';

  @override
  String contactRequestsSection(int count) {
    return 'Contact requests ($count)';
  }

  @override
  String get otherContacts => 'Other contacts';

  @override
  String get blocked => 'Blocked';

  @override
  String groupHeaderCount(String title, int count) {
    return '$title ($count)';
  }

  @override
  String groupHeaderOnline(String title, int online, int count) {
    return '$title ($online/$count)';
  }

  @override
  String get newBuddyGroup => 'New buddy group';

  @override
  String get name => 'Name';

  @override
  String get renameBuddyGroup => 'Rename buddy group';

  @override
  String get renameGroup => 'Rename group';

  @override
  String get deleteBuddyGroup => 'Delete group (keeps contacts)';

  @override
  String wantsToAddYou(String email) {
    return '$email wants to add you';
  }

  @override
  String optionsFor(String name) {
    return 'Options for $name';
  }

  @override
  String get unblock => 'Unblock';

  @override
  String get block => 'Block';

  @override
  String nicknameFor(String name) {
    return 'Nickname for $name';
  }

  @override
  String moveTo(String name) {
    return 'Move $name to';
  }

  @override
  String activeAlertsOff(String name) {
    return 'Active alerts off for $name';
  }

  @override
  String activeAlertsOn(String name) {
    return 'You\'ll be alerted when $name becomes active';
  }

  @override
  String blockConfirmTitle(String name) {
    return 'Block $name?';
  }

  @override
  String get blockConfirmBody =>
      'They won\'t be able to message you or see your presence. They aren\'t told.';

  @override
  String removeContactTitle(String name) {
    return 'Remove $name?';
  }

  @override
  String get removeContactBody =>
      'They will disappear from your buddy list. Your chat history stays on this device.';

  @override
  String get remove => 'Remove';

  @override
  String get findABuddy => 'Find a buddy';

  @override
  String get noBuddiesYet => 'No buddies yet.';

  @override
  String get addContact => 'Add a contact';

  @override
  String get groupOptions => 'Group options';

  @override
  String get decline => 'Decline';

  @override
  String get accept => 'Accept';

  @override
  String get waitingForAccept => 'Waiting for them to accept';

  @override
  String get cancelRequest => 'Cancel request';

  @override
  String get verified => 'Verified';

  @override
  String get safetyNumberChanged => 'Safety number changed';

  @override
  String get sendAMessage => 'Send a message';

  @override
  String get setNickname => 'Set nickname…';

  @override
  String get moveToGroup => 'Move to group…';

  @override
  String get activeAlerts => 'Active alerts';

  @override
  String get allowUrgent => 'Allow urgent messages';

  @override
  String get safetyNumber => 'Safety number';

  @override
  String get removeContact => 'Remove contact';

  @override
  String get nickname => 'Nickname';

  @override
  String get onlyYouSeeThis => 'Only you see this';

  @override
  String get noGroup => 'No group';

  @override
  String get idleAutomatic => 'Idle (automatic)';

  @override
  String get sharePersonalMessage => 'Share a personal message…';

  @override
  String awayPrefix(String message) {
    return 'Away: $message';
  }

  @override
  String get activeIdleAutomatic => 'Active (idle: automatic)';

  @override
  String statusInParens(String status) {
    return '($status)';
  }

  @override
  String get images => 'Images';

  @override
  String get awayMessageHint => 'Shown while you are busy, idle or offline';

  @override
  String get changeStatus => 'Change status';

  @override
  String get awayMessageMenu => 'Away message…';

  @override
  String get personalMessageMenu => 'Personal message…';

  @override
  String get nameAndPicture => 'Name and picture…';

  @override
  String get personalMessageHint => 'What\'s on your mind?';

  @override
  String get imageTooLarge => 'Pick an image under 2 MB';

  @override
  String get yourProfile => 'Your profile';

  @override
  String get changePicture => 'Change picture';

  @override
  String get displayName => 'Display name';

  @override
  String get profileEncryptedNote =>
      'Your profile is end-to-end encrypted: only your contacts can see it.';

  @override
  String inviteLinkNote(String expires) {
    return 'Works once. Expires $expires. Whoever uses it can register on your server and is added as your contact.';
  }

  @override
  String get inviteAccepted => 'Invite accepted';

  @override
  String get requestSent =>
      'Request sent. They need to accept before you can chat.';

  @override
  String get inviteLink => 'Invite link';

  @override
  String get inviteLinkHint => 'Paste an msv://invite link you were sent.';

  @override
  String get addContactIntro =>
      'Enter their email address, or paste an invite link they sent you.';

  @override
  String get emailOrInviteLink => 'Email or invite link';

  @override
  String get scanInviteQr => 'Scan invite QR';

  @override
  String get pasteInviteLink => 'Paste invite link';

  @override
  String get inviteSomeoneNew => 'Invite someone new instead';

  @override
  String get add => 'Add';

  @override
  String get linkCopied => 'Link copied';

  @override
  String get copyLink => 'Copy link';

  @override
  String get done => 'Done';

  @override
  String get deleteForMeTitle => 'Delete for me?';

  @override
  String get deleteForMeBody =>
      'The message is removed from all your devices. Others still see it.';

  @override
  String get delete => 'Delete';

  @override
  String get deleteForEveryoneTitle => 'Delete for everyone?';

  @override
  String get deleteForEveryoneBody =>
      'Everyone in this chat will see \"This message was deleted\".';

  @override
  String get useInviteTitle => 'Use this invite?';

  @override
  String get addContactAction => 'Add contact';

  @override
  String get openLinkTitle => 'Open link?';

  @override
  String disappearingTooltip(String duration) {
    return 'Disappearing messages: $duration';
  }

  @override
  String get groupInfo => 'Group info';

  @override
  String get chatInfo => 'Chat info';

  @override
  String get unmute => 'Unmute';

  @override
  String get mute => 'Mute';

  @override
  String get unpin => 'Unpin';

  @override
  String get pin => 'Pin';

  @override
  String get unarchive => 'Unarchive';

  @override
  String get archive => 'Archive';

  @override
  String keyChangedBanner(String name) {
    return '$name\'s safety number changed. This can mean they reinstalled, or that someone is intercepting. Verify before sharing anything sensitive.';
  }

  @override
  String get integrityWarningBanner =>
      'The server sent inconsistent group-change information. The change was applied, but messages in this group may not reach everyone.';

  @override
  String typingOne(String name) {
    return '$name is typing…';
  }

  @override
  String typingMany(String names) {
    return '$names are typing…';
  }

  @override
  String memberCountAdmin(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count members · you are an admin',
      one: '1 member · you are an admin',
    );
    return '$_temp0';
  }

  @override
  String get noteToSelfSubtitle => 'Only you · synced to your devices';

  @override
  String get searchThisChat => 'Search this chat';

  @override
  String get noMatches => 'No matches';

  @override
  String get emptyNoteToSelf => 'Notes to self sync to all your devices.';

  @override
  String get emptyChat => 'No messages yet. Say hi!';

  @override
  String get copied => 'Copied';

  @override
  String get couldNotOpenLink => 'Couldn\'t open the link';

  @override
  String get jumpToDate => 'Jump to date';

  @override
  String get conversationUnavailable =>
      'This conversation is no longer available';

  @override
  String get sendNudge => 'Send a nudge';

  @override
  String get searchInChat => 'Search in this chat';

  @override
  String get chatOptions => 'Chat options';

  @override
  String get jumpToDateMenu => 'Jump to date…';

  @override
  String get markAsUnread => 'Mark as unread';

  @override
  String get closeTab => 'Close tab';

  @override
  String get verify => 'Verify';

  @override
  String get dismiss => 'Dismiss';

  @override
  String get jumpToLatest => 'Jump to latest';

  @override
  String get closeSearch => 'Close search';

  @override
  String get newMessagesDivider => 'New messages';

  @override
  String get typingSeveral => 'Several people are typing…';

  @override
  String get previewNoteToSelf => 'Notes synced to your devices';

  @override
  String get previewSayHi => 'Say hi!';

  @override
  String previewFromMe(String message) {
    return 'You: $message';
  }

  @override
  String previewFrom(String name, String message) {
    return '$name: $message';
  }

  @override
  String archivedCount(int count) {
    return 'Archived ($count)';
  }

  @override
  String get noArchivedChats => 'No archived chats';

  @override
  String get noConversations => 'No conversations yet';

  @override
  String get archivedChats => 'Archived chats';

  @override
  String get spoilerHidden => 'Spoiler, tap to reveal';

  @override
  String get youSentNudge => 'You sent a nudge!';

  @override
  String disappearsAt(String time) {
    return 'Disappears $time';
  }

  @override
  String get editedMarker => 'edited · ';

  @override
  String get urgentMarker => 'Urgent ';

  @override
  String get messageUnavailable => 'Message unavailable';

  @override
  String get messageDeleted => 'This message was deleted';

  @override
  String get messageUnsupported =>
      'This message needs a newer version of m-s-ven.';

  @override
  String get notSentRetry => 'Not sent · Retry';

  @override
  String get reply => 'Reply';

  @override
  String get edit => 'Edit';

  @override
  String get editHistory => 'Edit history';

  @override
  String get copyText => 'Copy text';

  @override
  String get copyMessageLink => 'Copy link to message';

  @override
  String get retry => 'Retry';

  @override
  String get deleteForMe => 'Delete for me';

  @override
  String get deleteForEveryone => 'Delete for everyone';

  @override
  String get moreReactions => 'More reactions';

  @override
  String get versionCurrent => 'Current';

  @override
  String get versionOriginal => 'Original';

  @override
  String get versionEdited => 'Edited';

  @override
  String get editHistoryFailed => 'Could not load the edit history';

  @override
  String get noEarlierVersions => 'No earlier versions';

  @override
  String get emojiSmileys => 'Smileys';

  @override
  String get emojiPeople => 'People';

  @override
  String get emojiHearts => 'Hearts';

  @override
  String get emojiNature => 'Nature & food';

  @override
  String get emojiActivities => 'Activities & objects';

  @override
  String get emojiClassic => 'Classic';

  @override
  String get editingMessage => 'Editing message';

  @override
  String replyingTo(String name, String message) {
    return 'Replying to $name: $message';
  }

  @override
  String get editMessageHint => 'Edit message';

  @override
  String get typeMessageHint => 'Type a message';

  @override
  String get saveEdit => 'Save edit';

  @override
  String get send => 'Send';

  @override
  String get blockedComposer =>
      'You blocked this contact. Unblock them to send messages.';

  @override
  String get urgent => 'Urgent';

  @override
  String get silent => 'Silent';

  @override
  String get emoji => 'Emoji';

  @override
  String get giphyPickerTitle => 'Search GIPHY';

  @override
  String get giphySearch => 'Search GIFs';

  @override
  String get giphySearchDisclosure =>
      'Searching sends your search terms and IP address to GIPHY. Selecting a GIF sends it as a message.';

  @override
  String get giphyNoResults => 'No GIFs found.';

  @override
  String get giphySearchFailed => 'GIPHY search failed. Try again.';

  @override
  String get giphyMediaLabel => 'GIPHY GIF';

  @override
  String get giphyLoad => 'Load GIF';

  @override
  String get giphyLoadDisclosure =>
      'Loading shares your IP address and which GIF you view with GIPHY.';

  @override
  String get giphyLoadFailed => 'Could not load the GIF.';

  @override
  String get giphyUnavailable => 'GIPHY GIF unavailable';

  @override
  String get sendOptions => 'Send options';

  @override
  String get urgentOption => 'Urgent (breaks through Busy if allowed)';

  @override
  String get silentOption => 'Silent (no notification)';

  @override
  String removeDeviceTitle(String name) {
    return 'Remove $name?';
  }

  @override
  String get removeDeviceBody =>
      'It is signed out, removed from all your chats and can no longer read new messages.';

  @override
  String deviceRemoved(String name) {
    return '$name removed';
  }

  @override
  String devicesIntro(int max) {
    return 'Every device is equal: each one has its own keys and can link or remove the others. You can have up to $max.';
  }

  @override
  String thisDeviceName(String name) {
    return '$name (this device)';
  }

  @override
  String deviceLinkedAt(String time) {
    return 'Linked $time';
  }

  @override
  String deviceLastActive(String time) {
    return 'last active $time';
  }

  @override
  String removeDeviceTooltip(String name) {
    return 'Remove $name';
  }

  @override
  String get newDeviceCodeHint =>
      'On the new device choose \"Link this device\", show its QR code and copy the code, then paste it here.';

  @override
  String get linkNewDeviceIntro =>
      'On the new device, install m-s-ven and choose \"Link this device to my account\". Then either:';

  @override
  String get scanNewDeviceCode => 'Scan the code on the new device';

  @override
  String get pasteNewDeviceCode => 'Paste the new device\'s code';

  @override
  String get linkDeviceWarning =>
      'Only link devices you own. A linked device can read all new messages and act as you.';

  @override
  String get linkNewDevice => 'Link a new device';

  @override
  String get newDeviceCode => 'New device\'s code';

  @override
  String get connecting => 'Connecting…';

  @override
  String get deviceLinked =>
      'Device linked. It will catch up on your contacts and chats.';

  @override
  String get showCodeForNewDevice => 'Show a code for the new device to scan';

  @override
  String get scanThisWithNewDevice =>
      'Scan this with the new device\n(or copy the code and paste it there)';

  @override
  String get pasteCodeHint =>
      'On the other device choose \"Copy code\" under its QR code, then paste it here.';

  @override
  String get qrCode => 'QR code';

  @override
  String get code => 'Code';

  @override
  String get paste => 'Paste';

  @override
  String get continueAction => 'Continue';

  @override
  String get pasteInstead => 'Paste instead';

  @override
  String get copyCode => 'Copy code';

  @override
  String get codeCopied => 'Code copied';

  @override
  String get revokedBody =>
      'One of your other devices removed this one, so it can no longer send or receive messages. The messages, contacts and keys stored here can\'t be used any more.';

  @override
  String get revokedHint =>
      'Remove the local data to start over: then you can link this device to your account again or create a new account. Your other devices are not affected.';

  @override
  String get revokedTitle => 'This device was removed from your account';

  @override
  String get removeLocalData => 'Remove local data';

  @override
  String get theirSafetyNumberHint =>
      'Paste the code from their safety-number screen (\"Copy code\"), or the 60 digits.';

  @override
  String markVerifiedBody(String name) {
    return 'Mark $name as verified?';
  }

  @override
  String get numbersDontMatchBody =>
      'Make sure you are comparing with the right person. If they recently reinstalled, their number changes.';

  @override
  String safetyNumberTitle(String name) {
    return 'Safety number · $name';
  }

  @override
  String safetyNumberChangedCard(String name) {
    return '$name\'s safety number changed. Compare it again, in person or over a call, before trusting the chat.';
  }

  @override
  String safetyNumberExplainer(String name) {
    return 'If these numbers match on both phones or computers, your chat with $name is end-to-end encrypted with nobody in between.';
  }

  @override
  String get scanTheirCode => 'Scan their code';

  @override
  String get compareTheirCode => 'Compare with their code';

  @override
  String get theirSafetyNumber => 'Their safety number';

  @override
  String get numbersMatch => 'Numbers match';

  @override
  String get markVerified => 'Mark verified';

  @override
  String get numbersDontMatch => 'Numbers don\'t match';

  @override
  String get safetyNumberQr => 'Safety number QR code';

  @override
  String get verifiedSubtitle => 'Shows a check next to their name';

  @override
  String get disappearingExplainer =>
      'New messages are deleted from every device after this long. Applies to everyone in the chat.';

  @override
  String get groupName => 'Group name';

  @override
  String get safetyChangedVerifyAgain => 'Changed — verify again';

  @override
  String get notVerified => 'Not verified';

  @override
  String membersSection(int count) {
    return 'Members ($count)';
  }

  @override
  String get clearHistoryTitle => 'Clear history?';

  @override
  String get clearHistoryBody =>
      'Removes all messages in this chat from your devices.';

  @override
  String get leaveGroup => 'Leave group';

  @override
  String leaveGroupTitle(String name) {
    return 'Leave $name?';
  }

  @override
  String get leaveGroupAdminNote =>
      'If you\'re the last admin, the longest-standing member becomes admin.';

  @override
  String get leave => 'Leave';

  @override
  String nameYou(String name) {
    return '$name (you)';
  }

  @override
  String memberOptionsFor(String name) {
    return 'Member options for $name';
  }

  @override
  String removeMemberTitle(String name, String group) {
    return 'Remove $name from $group?';
  }

  @override
  String get removeAsAdmin => 'Remove as admin';

  @override
  String get makeAdmin => 'Make admin';

  @override
  String get disappearingMessages => 'Disappearing messages';

  @override
  String get conversationGone => 'Conversation gone';

  @override
  String get muteNotifications => 'Mute notifications';

  @override
  String get pinToTop => 'Pin to top';

  @override
  String get archived => 'Archived';

  @override
  String get contactOptions => 'Contact options';

  @override
  String get addMembers => 'Add members';

  @override
  String get groupAdmissionWaiting => 'Waiting for guardian approval';

  @override
  String get groupAdmissionWaitingBody =>
      'Messages may stay queued until this add is resolved. Ask the guardian to review the request, or stop this device from trying to add these members.';

  @override
  String get groupAdmissionChecking => 'Checking guardian approval';

  @override
  String get groupAdmissionCheckingBody =>
      'This device will continue checking when connected. Messages may stay queued until the add is resolved.';

  @override
  String get groupAdmissionDenied => 'Guardian declined the member add';

  @override
  String get groupAdmissionDeniedBody =>
      'This add did not take effect. Check with the guardian before asking to add these members again.';

  @override
  String get groupAdmissionExpired => 'Stopped waiting for guardian approval';

  @override
  String get groupAdmissionExpiredBody =>
      'This device timed out waiting for approval. To try again, choose Add members.';

  @override
  String get groupAdmissionFailed => 'Could not complete the member add';

  @override
  String get groupAdmissionFailedBody =>
      'The group or the selected accounts may have changed. Review the members before trying again.';

  @override
  String get groupAdmissionStop => 'Stop waiting';

  @override
  String get groupAdmissionStopBody =>
      'This stops the queued add on this device. It does not withdraw the request from the guardian\'s approval list.';

  @override
  String get clearHistory => 'Clear history on my devices';

  @override
  String get admin => 'Admin';

  @override
  String get notInContacts => 'Not in your contacts';

  @override
  String get removeFromGroup => 'Remove from group';

  @override
  String get groupNameHelper =>
      'Only members can see the name. You will be an admin.';

  @override
  String membersSelected(int count) {
    return 'Members ($count selected)';
  }

  @override
  String get addContactsFirst => 'Add some contacts first.';

  @override
  String get newGroup => 'New group';

  @override
  String get create => 'Create';

  @override
  String get everyoneAlreadyHere => 'Everyone in your list is already here.';

  @override
  String get deviceNameAndroid => 'Android phone';

  @override
  String get deviceNameWindows => 'Windows PC';

  @override
  String get deviceNameMac => 'Mac';

  @override
  String get deviceNameLinux => 'Linux desktop';

  @override
  String get deviceNameOther => 'This device';

  @override
  String get registrationByInvite =>
      'Registration is by invite. Ask whoever runs your server for an invite code or link.';

  @override
  String get inviteCodeOrLink => 'Invite code or link';

  @override
  String get inviteCodeHelper =>
      'Pasting an msv://invite link fills in the server too';

  @override
  String get server => 'Server';

  @override
  String get deviceNameLabel => 'Name for this device';

  @override
  String get hidePassword => 'Hide password';

  @override
  String get showPassword => 'Show password';

  @override
  String get codeFromOtherDeviceHint =>
      'On a device that is already signed in, open Devices → Link a new device → Show a code, then copy the code and paste it here.';

  @override
  String get linkThisDeviceIntro =>
      'Every device is equal. Link this one from a device that is already signed in: open Devices → Link a new device there.';

  @override
  String get scanOtherDeviceCode => 'Scan the other device\'s code';

  @override
  String get pasteOtherDeviceCode => 'Paste the other device\'s code';

  @override
  String get scanThisWithSignedInDevice =>
      'Scan this with your signed-in device\n(or copy the code and paste it there)';

  @override
  String get tagline => 'Your buddy list, end-to-end encrypted.';

  @override
  String get createAnAccount => 'Create an account';

  @override
  String get linkThisDeviceToAccount => 'Link this device to my account';

  @override
  String get required => 'Required';

  @override
  String get useWssAddress => 'Use a wss:// address';

  @override
  String get enterYourEmail => 'Enter your email';

  @override
  String get password => 'Password';

  @override
  String get atLeast8Chars => 'At least 8 characters';

  @override
  String get createAccount => 'Create account';

  @override
  String get enterServerFirst => 'Enter your server address first';

  @override
  String get codeFromOtherDevice => 'Code from your other device';

  @override
  String get waitingForOtherDevice => 'Waiting for your other device…';

  @override
  String get linkThisDevice => 'Link this device';

  @override
  String get showQrToScan => 'Show a QR code to scan';

  @override
  String get startupNoCoreTitle => 'Couldn\'t load the msv core library';

  @override
  String startupNoCoreDetail(String error) {
    return 'The native library (msv_bridge) failed to load: $error';
  }

  @override
  String get startupHintDemo => 'Run with --demo to try the app without it.';

  @override
  String get startupOpenFailedTitle => 'Couldn\'t open your messages';

  @override
  String startupDataDir(String path) {
    return 'Data: $path';
  }

  @override
  String get startupNoKeystoreTitle => 'No system keystore available';

  @override
  String get startupNoKeystore =>
      'msv keeps the key of its encrypted database in the system keystore and won\'t store it in plain text.';

  @override
  String startupDetails(String details) {
    return 'Details: $details';
  }

  @override
  String get startupKeyDamagedTitle => 'The database key is damaged';

  @override
  String startupKeyInvalid(String name) {
    return 'The keystore entry \"$name\" is not a valid key.';
  }

  @override
  String startupKeyWrongLength(String name, int length) {
    return 'The keystore entry \"$name\" has $length bytes instead of 32.';
  }

  @override
  String get startupKeyMissingTitle => 'The database key is missing';

  @override
  String startupKeyMissing(String path) {
    return 'There is a database in $path, but its key is not in the system keystore any more, so it cannot be opened. Restore the keystore, or move the folder away to start over.';
  }

  @override
  String get startupKeyStoreFailedTitle => 'Couldn\'t store the database key';

  @override
  String get startupHintLinuxKeystore =>
      'Start a Secret Service provider (GNOME Keyring or KWallet) and unlock it, or run with --demo.';

  @override
  String get deviceKindDesktop => 'Desktop';

  @override
  String get deviceKindPhone => 'Phone';

  @override
  String get deviceKindBot => 'Bot';

  @override
  String get unreadOverflow => '99+';

  @override
  String get more => 'More';

  @override
  String get simulateMenu => 'Simulate…';

  @override
  String get searchMessages => 'Search messages';

  @override
  String get pickABuddy => 'Pick a buddy to start chatting';

  @override
  String get tabsHint => 'Conversations open here as tabs.';

  @override
  String get chats => 'Chats';

  @override
  String get themeSystem => 'System';

  @override
  String get themeLight => 'Light';

  @override
  String get themeDark => 'Dark';

  @override
  String get settingsAccessibilityNote =>
      'Text size and reduced motion follow your system settings';
}
