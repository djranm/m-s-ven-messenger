import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/app_controller.dart';
import '../../app/chat_controller.dart';
import '../../app/format.dart';
import '../../core/core_api.dart';
import '../../l10n/l10n.dart';

const _channel = MethodChannel('org.msven.msv/location');

bool get _supportsDeviceLocation =>
    !kIsWeb && defaultTargetPlatform == TargetPlatform.android;

bool _validCoordinates(double? latitude, double? longitude) =>
    latitude != null &&
    latitude.isFinite &&
    latitude.abs() <= 90 &&
    longitude != null &&
    longitude.isFinite &&
    longitude.abs() <= 180;

typedef _Coordinates = ({double latitude, double longitude});

_Coordinates? _decodeCoordinates(Map<Object?, Object?>? args) {
  final latitude = args?['latitude'];
  final longitude = args?['longitude'];
  if (latitude is! num || longitude is! num) return null;
  final lat = latitude.toDouble(), lon = longitude.toDouble();
  return _validCoordinates(lat, lon) ? (latitude: lat, longitude: lon) : null;
}

String _locationError(String? code) => switch (code) {
  'permission-denied' =>
    'Allow location access in Android settings or enter coordinates manually.',
  'notifications-denied' =>
    'Enable notifications for live location so you can see and stop sharing.',
  'location-disabled' =>
    'Turn on device location in Android settings and try again.',
  'not-foreground' => 'Keep m-s-ven open while starting live location.',
  'timeout' => 'Could not get a recent location fix. Try again or enter coordinates manually.',
  'busy' => 'A location request is already in progress.',
  'send-failed' => 'A location update could not be sent. Live sharing stopped.',
  _ => 'Device location is unavailable. You can enter coordinates manually.',
};

Future<void> showLocationShareDialog(
  BuildContext context, {
  required ChatController chat,
}) async {
  await showDialog<void>(
    context: context,
    barrierDismissible: false,
    builder: (_) => _LocationShareDialog(chat: chat),
  );
}

class _LocationShareDialog extends StatefulWidget {
  const _LocationShareDialog({required this.chat});

  final ChatController chat;

  @override
  State<_LocationShareDialog> createState() => _LocationShareDialogState();
}

class _LocationShareDialogState extends State<_LocationShareDialog> {
  final _form = GlobalKey<FormState>();
  final _latitude = TextEditingController();
  final _longitude = TextEditingController();
  bool _readingPoint = false;
  bool _waitingForFix = false;
  bool _sending = false;
  String? _error;
  int _minutes = 15;

  @override
  void dispose() {
    if (_waitingForFix) {
      unawaited(
        _channel.invokeMethod<void>('cancelPoint').catchError((Object _) {}),
      );
    }
    _latitude.dispose();
    _longitude.dispose();
    super.dispose();
  }

  Future<void> _fillPoint() async {
    setState(() {
      _readingPoint = true;
      _error = null;
    });
    try {
      final allowed = await _channel.invokeMethod<bool>('requestPermission');
      if (!mounted) return;
      if (allowed != true) throw PlatformException(code: 'permission-denied');
      _waitingForFix = true;
      final args = await _channel.invokeMapMethod<Object?, Object?>('getPoint');
      if (!mounted) return;
      final point = _decodeCoordinates(args);
      if (point == null) throw PlatformException(code: 'unavailable');
      _latitude.text = point.latitude.toStringAsFixed(6);
      _longitude.text = point.longitude.toStringAsFixed(6);
    } on PlatformException catch (e) {
      if (mounted && e.code != 'canceled') {
        setState(() => _error = _locationError(e.code));
      }
    } on MissingPluginException {
      if (mounted) setState(() => _error = _locationError(null));
    } finally {
      _waitingForFix = false;
      if (mounted) setState(() => _readingPoint = false);
    }
  }

  Future<void> _sendPoint() async {
    if (_form.currentState?.validate() != true) return;
    final lat = double.parse(_latitude.text.trim());
    final lon = double.parse(_longitude.text.trim());
    final chat = widget.chat;
    setState(() {
      _sending = true;
      _error = null;
    });
    try {
      if (!chat.atLatest) await chat.jumpToLatest();
      if (!mounted) return;
      if (chat.app.phase != AppPhase.ready ||
          chat.app.conversation(chat.id) == null) {
        setState(() => _error = 'This chat is no longer available.');
        return;
      }
      await chat.app.core.sendLocation(chat.id, lat, lon);
      if (mounted) Navigator.of(context).pop();
    } on CoreError catch (e) {
      if (mounted) setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  Future<void> _startLive() async {
    setState(() {
      _sending = true;
      _error = null;
    });
    try {
      final allowed = await _channel.invokeMethod<bool>('requestPermission');
      if (!mounted) return;
      if (allowed != true) throw PlatformException(code: 'permission-denied');
      final notifications = await _channel.invokeMethod<bool>(
        'requestNotifications',
      );
      if (!mounted) return;
      if (notifications != true) {
        throw PlatformException(code: 'notifications-denied');
      }
      await _live.start(widget.chat, Duration(minutes: _minutes));
    } on PlatformException catch (e) {
      if (mounted) setState(() => _error = _locationError(e.code));
    } on MissingPluginException {
      if (mounted) setState(() => _error = _locationError(null));
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  Widget _field(String label, int max, TextEditingController controller) =>
      TextFormField(
        controller: controller,
        enabled: !_sending && !_readingPoint,
        decoration: InputDecoration(labelText: label),
        keyboardType: const TextInputType.numberWithOptions(
          signed: true,
          decimal: true,
        ),
        textDirection: TextDirection.ltr,
        validator: (value) {
          final number = double.tryParse(value?.trim() ?? '');
          return number == null || !number.isFinite || number.abs() > max
              ? 'Enter a number from −$max to $max.'
              : null;
        },
      );

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: _live,
    builder: (context, _) {
      final live = _live.session;
      final active = live != null;
      final busy = _sending || _readingPoint;
      final error =
          _error ?? (_live.error == null ? null : _locationError(_live.error));
      final title = live?.chat.app.conversation(live.chat.id)?.title;
      final direction = Directionality.of(context);
      return PopScope(
        canPop: !_sending,
        child: AlertDialog(
          title: const Text('Share location'),
          scrollable: true,
          content: SizedBox(
            width: 380,
            child: Form(
              key: _form,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (live != null) ...[
                    Text(
                      title == null
                          ? 'Live location is on'
                          : 'Live location is on in ${isolateIfForeign(title, direction)}',
                    ),
                    Text('Ends at ${formatClock(live.expiresAt)}.'),
                    if (!live.online)
                      const Text('Offline. Updates pause until you reconnect.')
                    else if (!live.sentFix)
                      const Text('Waiting for a device location fix…'),
                    const SizedBox(height: 8),
                    const Text(
                      'Stopping prevents new updates. An update already being sent may still arrive, and recipients can keep locations they’ve seen.',
                    ),
                  ] else ...[
                    const Text(
                      'Coordinates are sent encrypted to this chat. Maps are not loaded.',
                    ),
                    _field('Latitude', 90, _latitude),
                    _field('Longitude', 180, _longitude),
                    if (_supportsDeviceLocation) ...[
                      TextButton.icon(
                        onPressed: busy ? null : _fillPoint,
                        icon: const Icon(Icons.my_location),
                        label: Text(
                          _readingPoint
                              ? 'Finding location…'
                              : 'Use device location',
                        ),
                      ),
                      const Divider(),
                      const Text(
                        'Live sharing sends updates even when the app is in the background. Android shows a notification with a Stop action.',
                      ),
                      const SizedBox(height: 8),
                      Wrap(
                        spacing: 10,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: [
                          DropdownButton<int>(
                            value: _minutes,
                            onChanged: busy
                                ? null
                                : (n) => setState(() => _minutes = n!),
                            items: const [
                              DropdownMenuItem(
                                value: 15,
                                child: Text('15 minutes'),
                              ),
                              DropdownMenuItem(
                                value: 30,
                                child: Text('30 minutes'),
                              ),
                              DropdownMenuItem(
                                value: 60,
                                child: Text('1 hour'),
                              ),
                            ],
                          ),
                          OutlinedButton(
                            onPressed: busy ? null : _startLive,
                            child: const Text('Start live sharing'),
                          ),
                        ],
                      ),
                    ] else ...[
                      const SizedBox(height: 8),
                      const Text(
                        'Enter coordinates manually. Device and live location are available only on Android.',
                      ),
                    ],
                  ],
                  if (busy) const LinearProgressIndicator(),
                  if (error != null)
                    Text(
                      error,
                      style: TextStyle(
                        color: Theme.of(context).colorScheme.error,
                      ),
                    ),
                ],
              ),
            ),
          ),
          actions: [
            TextButton(
              onPressed: _sending ? null : () => Navigator.of(context).pop(),
              child: Text(active ? context.l10n.done : context.l10n.cancel),
            ),
            if (active)
              FilledButton(
                onPressed: _live.stop,
                child: const Text('Stop sharing'),
              )
            else
              FilledButton(
                onPressed: busy ? null : _sendPoint,
                child: const Text('Send point'),
              ),
          ],
        ),
      );
    },
  );
}

final _live = _LiveLocation();
const _maxLiveMs = Duration.millisecondsPerHour;

class _LiveSession {
  _LiveSession(this.chat, Duration duration)
    : account = chat.app.me,
      online = chat.app.connection.kind == ConnectionKind.online,
      expiresAt =
          DateTime.now().millisecondsSinceEpoch + duration.inMilliseconds;

  final ChatController chat;
  final AccountId? account;
  final int expiresAt;
  final id = Uuid.random();
  Timer? timer;
  StreamSubscription<AppToast>? appLifetime;
  bool sending = false;
  bool sentFix = false;
  bool online;

  bool get canShare =>
      account != null &&
      chat.app.me == account &&
      chat.app.phase == AppPhase.ready &&
      chat.app.conversation(chat.id) != null;
  bool get expired => DateTime.now().millisecondsSinceEpoch >= expiresAt;
}

/// One explicit Android session per app process, independent of chat navigation.
/// Locations are kept only for the call to the encrypted messaging API; no queue
/// of coordinates is kept in the UI or Android service.
class _LiveLocation extends ChangeNotifier {
  _LiveSession? session;
  String? error;

  Future<void> start(ChatController chat, Duration duration) async {
    if (session != null) throw PlatformException(code: 'busy');
    final run = _LiveSession(chat, duration);
    if (!run.canShare) throw PlatformException(code: 'unavailable');
    _channel.setMethodCallHandler(_onNative);
    session = run;
    error = null;
    chat.app.addListener(_onApp);
    run.appLifetime = chat.app.toasts.listen(
      null,
      onDone: () {
        if (session == run) stop();
      },
    );
    run.timer = Timer(duration, stop);
    try {
      await _channel.invokeMethod<void>('startLive', {
        'sessionId': run.id.hex,
        'expiresAt': run.expiresAt,
      });
    } catch (_) {
      if (session == run) _end(stopNative: false);
      rethrow;
    }
    notifyListeners();
  }

  void _onApp() {
    final run = session;
    if (run == null) return;
    if (!run.canShare) {
      stop();
      return;
    }
    final online = run.chat.app.connection.kind == ConnectionKind.online;
    if (run.online != online) {
      run.online = online;
      notifyListeners();
    }
  }

  Future<void> _onNative(MethodCall call) async {
    final run = session;
    final args = call.arguments;
    if (run == null || args is! Map || args['sessionId'] != run.id.hex) return;
    if (call.method == 'ended') {
      final reason = args['reason'];
      _end(stopNative: false, reason: reason is String ? reason : null);
      return;
    }
    if (call.method != 'fix') return;
    if (run.expired || !run.canShare) {
      stop();
      return;
    }
    // Rust submits live fixes once on the current connection, never from the
    // outbox. Skip offline or overlapping fixes; only send fresh ones.
    if (run.sending || !run.online) return;
    final point = _decodeCoordinates(args);
    if (point == null) return;
    run.sending = true;
    try {
      await run.chat.app.core.sendLocation(
        run.chat.id,
        point.latitude,
        point.longitude,
        sessionId: run.id,
        expiresAt: run.expiresAt,
      );
      if (session == run && !run.sentFix) {
        run.sentFix = true;
        notifyListeners();
      }
    } on CoreError catch (e) {
      // A connection race, pending MLS operation or rate limit can drop one
      // fix. Keep sharing, but never retry the failed coordinate.
      if (session == run &&
          e.kind != CoreErrorKind.network &&
          e.kind != CoreErrorKind.rateLimited) {
        _end(reason: 'send-failed');
      }
    } finally {
      run.sending = false;
    }
  }

  void stop() => _end();

  void _end({bool stopNative = true, String? reason}) {
    final run = session;
    if (run == null) return;
    session = null;
    _channel.setMethodCallHandler(null);
    error = reason == 'expired' || reason == 'stopped' ? null : reason;
    run.timer?.cancel();
    run.chat.app.removeListener(_onApp);
    unawaited(run.appLifetime?.cancel());
    if (stopNative) {
      unawaited(
        _channel
            .invokeMethod<void>('stopLive', {'sessionId': run.id.hex})
            .catchError((Object _) {}),
      );
    }
    notifyListeners();
  }
}

/// The in-chat view never geocodes these coordinates, opens a map, or fetches
/// tiles. Live coordinates are hidden once their advertised expiry passes.
class LocationMessage extends StatefulWidget {
  const LocationMessage({
    super.key,
    required this.body,
    required this.color,
    this.messageExpiry,
    this.now = DateTime.now,
  });

  final LocationBody body;
  final Color color;

  /// The core can shorten a live expiry using the local receipt time or the
  /// conversation's disappearing-message timer.
  final int? messageExpiry;

  final DateTime Function() now;

  @override
  State<LocationMessage> createState() => _LocationMessageState();
}

class _LocationMessageState extends State<LocationMessage>
    with WidgetsBindingObserver {
  Timer? _timer;
  bool _expired = false;
  int? _expiresAt;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _scheduleExpiry();
  }

  @override
  void didUpdateWidget(LocationMessage oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.body.expiresAt != widget.body.expiresAt ||
        oldWidget.body.sessionId != widget.body.sessionId ||
        oldWidget.messageExpiry != widget.messageExpiry) {
      _scheduleExpiry();
    }
  }

  void _scheduleExpiry() {
    _timer?.cancel();
    _expired = false;
    _expiresAt = null;
    final until = widget.body.expiresAt;
    if (until == null || widget.body.sessionId == null) return;
    final now = widget.now().millisecondsSinceEpoch;
    final messageExpiry = widget.messageExpiry;
    final ends = messageExpiry != null && messageExpiry < until
        ? messageExpiry
        : until;
    final remaining = (ends - now).clamp(0, _maxLiveMs).toInt();
    _expiresAt = now + remaining;
    if (remaining == 0) {
      _expired = true;
    } else {
      _timer = Timer(Duration(milliseconds: remaining), () {
        setState(() => _expired = true);
      });
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final until = _expiresAt;
    if (state == AppLifecycleState.resumed &&
        !_expired &&
        until != null &&
        until <= widget.now().millisecondsSinceEpoch) {
      setState(() => _expired = true);
      _timer?.cancel();
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _timer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final body = widget.body;
    final until = _expiresAt;
    final live = body.sessionId != null;
    final valid =
        _validCoordinates(body.latitude, body.longitude) &&
        live == (body.expiresAt != null);
    final expired =
        _expired ||
        (until != null && until <= widget.now().millisecondsSinceEpoch);
    final label = !valid
        ? 'Location unavailable'
        : !live
        ? 'Shared location'
        : expired
        ? 'Live location ended'
        : 'Live location update';
    final style = TextStyle(color: widget.color);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Wrap(
          spacing: 4,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Icon(
              live ? Icons.location_searching : Icons.location_on_outlined,
              size: 16,
              color: widget.color,
            ),
            Text(label, style: style.copyWith(fontWeight: FontWeight.w600)),
          ],
        ),
        if (valid && !expired)
          SelectableText(
            '${body.latitude.toStringAsFixed(6)}, ${body.longitude.toStringAsFixed(6)}',
            textDirection: TextDirection.ltr,
            style: style,
          ),
        if (valid && !expired && until != null)
          Text('Expires at ${formatClock(until)}.', style: style),
      ],
    );
  }
}
