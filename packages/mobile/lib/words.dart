import 'dart:ui';

/// The words of the app, in English unless the phone is in French.
String tr(String en, String fr) => PlatformDispatcher.instance.locale.languageCode == 'fr' ? fr : en;

String ago(int stamp) {
  final then = DateTime.fromMillisecondsSinceEpoch(stamp);
  final since = DateTime.now().difference(then);
  if (since.inMinutes < 1) return tr('now', 'à l’instant');
  if (since.inHours < 1) return '${since.inMinutes} min';
  if (since.inDays < 1) return '${since.inHours} h';
  if (since.inDays < 7) return tr('${since.inDays} d', '${since.inDays} j');
  final day = then.day.toString().padLeft(2, '0');
  final month = then.month.toString().padLeft(2, '0');
  return tr('$month/$day', '$day/$month');
}
