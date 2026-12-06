import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';

import 'whiteboard_document.dart';

/// Trusted native implementation of the bundled whiteboard. This widget has no
/// Core API; its only host capabilities are reading and appending to one log.
class WhiteboardPage extends StatefulWidget {
  const WhiteboardPage({super.key, required this.read, required this.append});

  final Future<List<String>> Function() read;
  final Future<void> Function(String payload) append;

  @override
  State<WhiteboardPage> createState() => _WhiteboardPageState();
}

class _WhiteboardPageState extends State<WhiteboardPage> {
  List<List<int>> _strokes = [];
  List<int> _active = [];
  int? _pointer;
  bool _ready = false;
  bool _full = false;
  bool _writing = false;
  bool _reading = false;
  String? _error;
  Timer? _refresh;

  @override
  void initState() {
    super.initState();
    unawaited(_read());
    _refresh = Timer.periodic(const Duration(seconds: 2), (_) => _read());
  }

  @override
  void dispose() {
    _refresh?.cancel();
    super.dispose();
  }

  Future<void> _read() async {
    if (_reading || _writing) return;
    _reading = true;
    try {
      final payloads = await widget.read();
      if (!mounted) return;
      setState(() {
        _strokes = payloads
            .take(maxWhiteboardStrokes)
            .map(decodeWhiteboardStroke)
            .whereType<List<int>>()
            .toList();
        _full = payloads.length >= maxWhiteboardStrokes;
        _ready = true;
        if (_error == 'Could not load the whiteboard.') _error = null;
      });
    } on Exception {
      if (mounted) {
        setState(() {
          _ready = false;
          _strokes = [];
          _active = [];
          _pointer = null;
          _error = 'Could not load the whiteboard.';
        });
      }
    } finally {
      _reading = false;
    }
  }

  void _point(Offset offset, double side) {
    int coordinate(double v) =>
        ((v / side).clamp(0.0, 1.0) * whiteboardScale).round();
    final x = coordinate(offset.dx);
    final y = coordinate(offset.dy);
    final last = _active.length;
    if (last >= 2 && _active[last - 2] == x && _active[last - 1] == y) return;
    if (last == maxStrokeCoordinates) {
      _active.replaceRange(last - 2, last, [x, y]);
    } else {
      _active.addAll([x, y]);
    }
  }

  Future<void> _finish() async {
    final payload = encodeWhiteboardStroke(_active);
    setState(() {
      _pointer = null;
      _writing = true;
      _error = null;
    });
    try {
      await widget.append(payload);
    } on Exception {
      if (mounted) setState(() => _error = 'Could not save this stroke.');
    } finally {
      if (mounted) {
        setState(() {
          _active = [];
          _writing = false;
        });
        await _read();
      }
    }
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('Whiteboard')),
    body: SafeArea(
      child: Column(
        children: [
          const Padding(
            padding: EdgeInsets.all(12),
            child: Text('Draw with a finger or mouse.'),
          ),
          Expanded(
            child: LayoutBuilder(
              builder: (context, bounds) {
                final side = math.min(bounds.maxWidth, bounds.maxHeight);
                if (side <= 0) return const SizedBox.shrink();
                return Center(
                  child: Listener(
                    behavior: HitTestBehavior.opaque,
                    onPointerDown: (event) {
                      if (!_ready ||
                          _pointer != null ||
                          _writing ||
                          _full ||
                          event.buttons != kPrimaryButton) {
                        return;
                      }
                      setState(() {
                        _pointer = event.pointer;
                        _active = [];
                        _point(event.localPosition, side);
                      });
                    },
                    onPointerMove: (event) {
                      if (_pointer != event.pointer) return;
                      setState(() => _point(event.localPosition, side));
                    },
                    onPointerCancel: (event) {
                      if (_pointer != event.pointer) return;
                      setState(() {
                        _pointer = null;
                        _active = [];
                      });
                    },
                    onPointerUp: (event) {
                      if (_pointer != event.pointer) return;
                      _point(event.localPosition, side);
                      unawaited(_finish());
                    },
                    child: SizedBox.square(
                      dimension: side,
                      child: RepaintBoundary(
                        child: CustomPaint(
                          painter: _BoardPainter([
                            ..._strokes,
                            if (_active.isNotEmpty) List<int>.of(_active),
                          ]),
                        ),
                      ),
                    ),
                  ),
                );
              },
            ),
          ),
          Padding(
            padding: const EdgeInsets.all(12),
            child: Text(
              _error ??
                  (_full
                      ? 'This whiteboard is full.'
                      : _writing
                      ? 'Saving stroke…'
                      : !_ready
                      ? 'Loading…'
                      : ''),
            ),
          ),
        ],
      ),
    ),
  );
}

class _BoardPainter extends CustomPainter {
  _BoardPainter(this.strokes);
  final List<List<int>> strokes;

  @override
  void paint(Canvas canvas, Size size) {
    final area = Offset.zero & size;
    canvas.clipRect(area);
    canvas.drawRect(area, Paint()..color = Colors.white);
    final pen = Paint()
      ..color = const Color(0xFF1A3C66)
      ..strokeWidth = 3
      ..strokeJoin = StrokeJoin.round
      ..strokeCap = StrokeCap.round;
    for (final stroke in strokes) {
      Offset point(int i) => Offset(
        stroke[i] * size.width / whiteboardScale,
        stroke[i + 1] * size.height / whiteboardScale,
      );
      final first = point(0);
      if (stroke.length == 2) {
        pen.style = PaintingStyle.fill;
        canvas.drawCircle(first, 1.5, pen);
        continue;
      }
      final path = Path()..moveTo(first.dx, first.dy);
      for (var i = 2; i < stroke.length; i += 2) {
        final next = point(i);
        path.lineTo(next.dx, next.dy);
      }
      pen.style = PaintingStyle.stroke;
      canvas.drawPath(path, pen);
    }
  }

  @override
  bool shouldRepaint(covariant _BoardPainter oldDelegate) => true;
}
