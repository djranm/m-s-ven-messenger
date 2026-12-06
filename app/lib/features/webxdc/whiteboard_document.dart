import 'dart:convert';

const whiteboardScale = 1000;
const maxWhiteboardStrokes = 512;
const maxStrokeCoordinates = 256;
const maxStrokeJsonBytes = 2048;

/// Exactly the payload in webxdc.sendUpdate({payload: {stroke: [...]}}).
/// No identity, chat metadata, HTML, links or file paths enter the renderer.
List<int>? decodeWhiteboardStroke(String payload) {
  if (payload.length > maxStrokeJsonBytes) return null;
  try {
    final value = jsonDecode(payload);
    if (value is! Map<String, dynamic> || value.length != 1) return null;
    final points = value['stroke'];
    if (points is! List ||
        points.length < 2 ||
        points.length > maxStrokeCoordinates ||
        points.length.isOdd) {
      return null;
    }
    final result = <int>[];
    for (final point in points) {
      if (point is! int || point < 0 || point > whiteboardScale) return null;
      result.add(point);
    }
    return result;
  } on FormatException {
    return null;
  }
}

String encodeWhiteboardStroke(List<int> coordinates) =>
    jsonEncode({'stroke': coordinates});
