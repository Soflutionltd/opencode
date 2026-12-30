import 'dart:math';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';

import 'desk.dart';
import 'look.dart';
import 'mac.dart';
import 'settings.dart';
import 'words.dart';

String percent(num own) => tr('${own.round()}%', '${own.round()} %');

List<Json> _windows(Json account) => (account['windows'] as List? ?? const <dynamic>[]).cast<Json>();

/// The part used of the fullest limit.
num? most(List<Json> accounts) {
  final all = accounts.expand(_windows).map((own) => own['used'] as num);
  return all.isEmpty ? null : all.reduce(max);
}

/// A number of tokens in a few characters.
String brief(num own) {
  final (size, unit) = switch (own) {
    >= 1e9 => (own / 1e9, tr('B', ' Md')),
    >= 1e6 => (own / 1e6, tr('M', ' M')),
    >= 1e3 => (own / 1e3, tr('k', ' k')),
    _ => (own, ''),
  };
  final text = unit.isEmpty || size >= 100 ? '${size.round()}' : size.toStringAsFixed(1);
  return '${text.replaceFirst('.', tr('.', ','))}$unit';
}

/// The limits of each account, and where the tokens went.
class UsagePage extends StatefulWidget {
  const UsagePage({super.key, required this.desk});
  final Desk desk;
  @override
  State<UsagePage> createState() => _UsagePageState();
}

class _UsagePageState extends State<UsagePage> {
  static const _weeks = 24;
  List<Json>? _limits;
  Json? _today, _week, _long;
  String? _wrong;
  int _at = 0;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    Future<void> one(Future<void> work) async {
      try {
        await work;
      } on Refused catch (error) {
        if (mounted) setState(() => _wrong = error.status == 403 ? older() : error.message);
      } on Unreachable {
        if (mounted) setState(() => _wrong = tr('Your Mac did not answer.', 'Votre Mac n’a pas répondu.'));
      }
    }

    void put(void Function() work) {
      if (mounted) setState(work);
    }

    final desk = widget.desk;
    await one(desk.limits().then((own) => put(() => _limits = own)));
    // One after the other: the Mac reads them in the same place.
    await one(desk.spent(1).then((own) => put(() => _today = own)));
    await one(desk.spent(7).then((own) => put(() => _week = own)));
    // Whole weeks, from a Monday on.
    await one(desk.spent((_weeks - 1) * 7 + DateTime.now().weekday).then((own) => put(() => _long = own)));
  }

  @override
  Widget build(BuildContext context) {
    final limits = _limits;
    final accounts = [...?limits?.where((own) => _windows(own).isNotEmpty || own['problem'] != null)];
    final own = accounts.elementAtOrNull(min(_at, accounts.length - 1).clamp(0, 99));
    return Cards(
      tr('Usage', 'Utilisation'),
      children: [
        if (_wrong case final wrong?) below(context, wrong),
        if (limits == null && _wrong == null)
          const Padding(padding: EdgeInsets.symmetric(vertical: 60), child: CupertinoActivityIndicator()),
        if (accounts.length > 1)
          Transform.translate(
            offset: const Offset(-16, -6),
            child: Pills(
              [for (final own in accounts) own['maker'] as String],
              _at,
              (at) => setState(() => _at = at),
            ),
          ),
        if (own != null) _account(own),
        if (limits != null && accounts.isEmpty)
          below(
            context,
            tr(
              'No subscription tells its limits. Connect one on your Mac.',
              'Aucun abonnement n’indique ses limites. Connectez-en un sur votre Mac.',
            ),
          ),
        if (_today case final today?) _tiles(today),
        if (_long case final long?) ...[above(context, tr('Activity', 'Activité')), _activity(long)],
        if (_week case final week?) ..._projects(week),
      ],
    );
  }

  static String _name(Json own) {
    final minutes = (own['minutes'] as num).toInt();
    final hours = (minutes / 60).round(), days = (minutes / 1440).round();
    final period = minutes == 10080
        ? tr('Week', 'Semaine')
        : minutes < 1440
        ? tr(hours == 1 ? '1 hour' : '$hours hours', hours == 1 ? '1 heure' : '$hours heures')
        : tr('$days days', '$days jours');
    final scope = own['scope'];
    return scope == null ? period : '$period, $scope';
  }

  static String _reset(num at) {
    final then = DateTime.fromMillisecondsSinceEpoch((at * 1000).round());
    final minutes = then.minute.toString().padLeft(2, '0');
    final hour = tr('${then.hour}:$minutes', then.minute == 0 ? '${then.hour} h' : '${then.hour} h $minutes');
    if (then.difference(DateTime.now()).inHours < 12) {
      return tr('Resets at $hour', 'Se réinitialise à $hour');
    }
    final day = tr(
      const ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'][then.weekday - 1],
      const ['lundi', 'mardi', 'mercredi', 'jeudi', 'vendredi', 'samedi', 'dimanche'][then.weekday - 1],
    );
    return tr('Resets $day at $hour', 'Se réinitialise $day à $hour');
  }

  Widget _account(Json own) {
    final look = Look.of(context);
    final windows = _windows(own);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (windows.isNotEmpty)
          card(context, [
            for (final one in windows)
              MergeSemantics(
                child: Padding(
                  padding: const EdgeInsets.symmetric(vertical: 14),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        children: [
                          Expanded(
                            child: Text(_name(one), style: const TextStyle(fontWeight: FontWeight.w600)),
                          ),
                          Text(percent(one['used'] as num)),
                        ],
                      ),
                      const SizedBox(height: 7),
                      ClipRRect(
                        borderRadius: BorderRadius.circular(4),
                        child: LinearProgressIndicator(
                          value: ((one['used'] as num) / 100).clamp(0, 1).toDouble(),
                          minHeight: 7,
                          color: (one['used'] as num) >= 90 ? Look.yellow : look.ink,
                          backgroundColor: look.line,
                        ),
                      ),
                      if (one['reset'] case final num at) ...[
                        const SizedBox(height: 6),
                        Text(_reset(at), style: TextStyle(fontSize: 14, color: look.soft)),
                      ],
                    ],
                  ),
                ),
              ),
          ]),
        if (own['problem'] != null)
          below(
            context,
            tr(
              'These limits could not be read just now. Your Mac says why, in Statistics.',
              'Ces limites n’ont pas pu être lues à l’instant. Votre Mac en donne la raison, dans Statistiques.',
            ),
          ),
      ],
    );
  }

  Widget _tiles(Json today) {
    final look = Look.of(context);
    final total = today['total'] as Json;
    Widget tile(String number, String name) => Expanded(
      child: MergeSemantics(
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 13),
          decoration: BoxDecoration(color: look.card, borderRadius: BorderRadius.circular(22)),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(number, style: const TextStyle(fontSize: 22, height: 1.3, fontWeight: FontWeight.w700)),
              Text(name, style: TextStyle(fontSize: 14, height: 1.3, color: look.soft)),
            ],
          ),
        ),
      ),
    );
    return Padding(
      padding: const EdgeInsets.only(bottom: 14),
      child: IntrinsicHeight(
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            tile(brief(total['all'] as num), tr('tokens in 24 hours', 'tokens en 24 heures')),
            const SizedBox(width: 12),
            tile(
              '${total['conversations']}',
              total['conversations'] == 1
                  ? tr('active conversation', 'conversation active')
                  : tr('active conversations', 'conversations actives'),
            ),
          ],
        ),
      ),
    );
  }

  Widget _activity(Json long) {
    final look = Look.of(context);
    final days = [
      for (final own in (long['buckets'] as List).cast<Json>())
        (
          DateTime.fromMillisecondsSinceEpoch(own['at'] as int),
          (own['makers'] as Json).values.fold<num>(0, (sum, own) => sum + ((own as Json)['all'] as num)),
        ),
    ];
    final used = [...days.map((own) => own.$2).where((own) => own > 0)]..sort();
    // Among the days of work, not next to the busiest one.
    int level(num own) =>
        own == 0 ? 0 : 1 + (used.indexWhere((other) => other >= own) * 3 ~/ max(1, used.length)).clamp(0, 2);
    final shades = [look.line, Look.blue.withValues(alpha: .28), Look.blue.withValues(alpha: .58), Look.blue];
    final months = tr(
      'Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec',
      'janv. févr. mars avr. mai juin juil. août sept. oct. nov. déc.',
    ).split(' ');
    final marks = [0, days.length ~/ 3, days.length * 2 ~/ 3, days.length - 1];
    return card(context, [
      Semantics(
        label: used.length == 1
            ? tr('1 active day in $_weeks weeks', '1 jour actif en $_weeks semaines')
            : tr(
                '${used.length} active days in $_weeks weeks',
                '${used.length} jours actifs en $_weeks semaines',
              ),
        child: ExcludeSemantics(
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 15),
            child: Column(
              children: [
                Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    for (var week = 0; week < _weeks; week++)
                      Expanded(
                        child: Column(
                          children: [
                            for (final own in days.skip(week * 7).take(7))
                              AspectRatio(
                                aspectRatio: 1,
                                child: Container(
                                  margin: const EdgeInsets.all(1.4),
                                  decoration: BoxDecoration(
                                    color: shades[level(own.$2)],
                                    borderRadius: BorderRadius.circular(3),
                                  ),
                                ),
                              ),
                          ],
                        ),
                      ),
                  ],
                ),
                const SizedBox(height: 6),
                if (days.isNotEmpty)
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      for (final at in marks)
                        Text(
                          months[days[at].$1.month - 1],
                          style: TextStyle(fontSize: 12, height: 1.3, color: look.soft),
                        ),
                    ],
                  ),
              ],
            ),
          ),
        ),
      ),
    ]);
  }

  List<Widget> _projects(Json week) {
    final all = (week['projects'] as List).cast<Json>().where((own) => (own['all'] as num) > 0).toList();
    if (all.isEmpty) return const [];
    final whole = all.fold<num>(0, (sum, own) => sum + (own['all'] as num));
    return [
      above(context, tr('By project, seven days', 'Par projet, sept jours')),
      card(context, [
        for (final own in all.take(8))
          Entry(
            own['name'] as String? ?? tr('Chats', 'Chats'),
            now: percent((own['all'] as num) / whole * 100),
          ),
      ]),
    ];
  }
}
