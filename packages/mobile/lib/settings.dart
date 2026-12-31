import 'dart:async';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';

import 'desk.dart';
import 'drawer.dart';
import 'look.dart';
import 'mac.dart';
import 'models.dart';
import 'new.dart';
import 'said.dart';
import 'usage.dart';
import 'words.dart';

/// A page of cards, as those of the settings.
class Cards extends StatelessWidget {
  const Cards(this.title, {super.key, required this.children, this.closes = false});
  final String title;
  final bool closes;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Scaffold(
    backgroundColor: Look.of(context).back,
    body: SafeArea(
      bottom: false,
      child: Column(
        children: [
          Head(title, closes: closes),
          Expanded(
            child: ListView(
              padding: EdgeInsets.fromLTRB(16, 8, 16, MediaQuery.paddingOf(context).bottom + 24),
              children: children,
            ),
          ),
        ],
      ),
    ),
  );
}

/// Lines of a page of settings, on a card.
Widget card(BuildContext context, List<Widget> children) => Padding(
  padding: const EdgeInsets.only(bottom: 14),
  child: Block(color: Look.of(context).card, children: children),
);

/// What stands above a card.
Widget above(BuildContext context, String text) => Padding(
  padding: const EdgeInsets.fromLTRB(14, 10, 14, 7),
  child: Semantics(
    header: true,
    child: Text(
      text,
      style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600, color: Look.of(context).soft),
    ),
  ),
);

/// What a card means, under it.
Widget below(BuildContext context, String text) => Padding(
  padding: const EdgeInsets.fromLTRB(14, 0, 14, 16),
  child: Text(text, style: TextStyle(fontSize: 14, height: 1.4, color: Look.of(context).soft)),
);

/// A line with its value, that opens something.
class Entry extends StatelessWidget {
  const Entry(this.name, {super.key, this.icon, this.now = '', this.onTap, this.under});
  final IconData? icon;
  final String name, now;
  final String? under;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final content = Container(
      constraints: const BoxConstraints(minHeight: 50),
      padding: const EdgeInsets.symmetric(vertical: 8),
      child: Row(
        children: [
          if (icon != null) ...[Icon(icon, size: 21), const SizedBox(width: 13)],
          Expanded(
            flex: 3,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(name, style: const TextStyle(fontWeight: FontWeight.w500, height: 1.3)),
                if (under != null)
                  Text(
                    under!,
                    maxLines: 3,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(fontSize: 14, height: 1.35, color: look.soft),
                  ),
              ],
            ),
          ),
          if (now.isNotEmpty) ...[
            const SizedBox(width: 12),
            Flexible(
              flex: 2,
              child: Text(
                now,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                textAlign: TextAlign.end,
                style: TextStyle(fontSize: 15, color: look.soft),
              ),
            ),
          ],
          if (onTap != null) ...[
            const SizedBox(width: 7),
            Icon(CupertinoIcons.chevron_forward, size: 15, color: look.soft),
          ],
        ],
      ),
    );
    return onTap == null ? content : Press(onTap: onTap, child: content);
  }
}

/// A line that is on or off.
class Turn extends StatelessWidget {
  const Turn(this.name, this.on, this.onChange, {super.key});
  final String name;
  final bool on;
  final ValueChanged<bool> onChange;

  @override
  Widget build(BuildContext context) => MergeSemantics(
    child: Container(
      constraints: const BoxConstraints(minHeight: 50),
      padding: const EdgeInsets.symmetric(vertical: 6),
      child: Row(
        children: [
          Expanded(child: Text(name, style: const TextStyle(height: 1.3))),
          const SizedBox(width: 12),
          CupertinoSwitch(value: on, activeTrackColor: Look.green, onChanged: onChange),
        ],
      ),
    ),
  );
}

/// The settings of this phone, and what those of the Mac are.
class SettingsPage extends StatefulWidget {
  const SettingsPage({super.key, required this.desk, required this.onLeave});
  final Desk desk;
  final VoidCallback onLeave;
  @override
  State<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends State<SettingsPage> {
  Desk get _desk => widget.desk;
  List<Json>? _limits;

  @override
  void initState() {
    super.initState();
    unawaited(_desk.learn(null));
    unawaited(_read());
  }

  Future<void> _read() async {
    try {
      final own = await _desk.limits();
      if (mounted) setState(() => _limits = own);
    } on Exception {
      // Its page says why.
    }
  }

  void _push(Widget page) =>
      unawaited(Navigator.of(context).push(CupertinoPageRoute<void>(builder: (_) => page)));

  Future<void> _model() async {
    final now = Choice.of(_desk.choice<Json>('model'));
    final same = await choose(context, tr('Default model', 'Modèle par défaut'), now != null, [
      (
        false,
        tr('The last one used', 'Le dernier utilisé'),
        tr('A new conversation goes on with it.', 'Une nouvelle conversation le reprend.'),
      ),
      (
        true,
        now == null ? tr('Always the same', 'Toujours le même') : title(now, _desk.known),
        tr('Every new conversation starts with it.', 'Chaque nouvelle conversation commence avec lui.'),
      ),
    ]);
    if (same == null || !mounted) return;
    if (!same) return _desk.choose('model', null);
    final last =
        Choice.of(_desk.choice<Json>('lastModel')) ?? Choice.of(_desk.conversations.firstOrNull?.model);
    final own = await pickModel(context, _desk, null, now ?? last) ?? now ?? last;
    if (own != null) _desk.choose('model', own.json);
  }

  Future<void> _access() async {
    final own = await pickAccess(context, _desk.choice<bool>('asks') ?? false);
    if (own != null) _desk.choose('asks', own ? true : null);
  }

  static String _look(String own) => switch (own) {
    'light' => tr('Light', 'Clair'),
    'dark' => tr('Dark', 'Sombre'),
    _ => tr('Automatic', 'Automatique'),
  };

  Future<void> _appearance(String now) async {
    final own = await choose(context, tr('Appearance', 'Apparence'), now, [
      ('auto', _look('auto'), tr('As the iPhone.', 'Comme l’iPhone.')),
      for (final one in ['light', 'dark']) (one, _look(one), ''),
    ]);
    if (own != null) _desk.choose('look', own == 'auto' ? null : own);
  }

  Future<void> _leave() async {
    final demo = _desk.mac.demo;
    if (!demo) {
      final sure = await agree(
        context,
        tr('Disconnect this iPhone?', 'Délier cet iPhone ?'),
        tr(
          'To come back, you will scan a new code on your Mac.',
          'Pour revenir, il faudra scanner un nouveau code sur votre Mac.',
        ),
        tr('Disconnect', 'Délier'),
      );
      if (!sure) return;
      try {
        await _desk.mac.ask('POST', '/leave');
      } on Exception {
        // The Mac may be off. Its settings still list this phone, and can remove it.
      }
    }
    widget.onLeave();
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: _desk,
    builder: (context, _) {
      final model = Choice.of(_desk.choice<Json>('model'));
      final look = _desk.choice<String>('look') ?? 'auto';
      final used = most(_limits ?? const []);
      return Cards(
        tr('Settings', 'Réglages'),
        closes: true,
        children: [
          card(context, [
            Container(
              constraints: const BoxConstraints(minHeight: 68),
              padding: const EdgeInsets.symmetric(vertical: 10),
              child: Row(
                children: [
                  const Icon(CupertinoIcons.device_laptop, size: 28),
                  const SizedBox(width: 14),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          _desk.mac.name,
                          style: const TextStyle(fontWeight: FontWeight.w600, height: 1.3),
                        ),
                        Text(
                          _desk.mac.demo
                              ? tr('Demonstration, nothing is real', 'Démonstration, rien n’est réel')
                              : tr(
                                  'Must be on, with ArcCode running',
                                  'Doit être allumé, avec ArcCode en marche',
                                ),
                          style: TextStyle(fontSize: 14, height: 1.35, color: Look.of(context).soft),
                        ),
                      ],
                    ),
                  ),
                  Reached(_desk),
                ],
              ),
            ),
          ]),
          card(context, [
            Entry(
              tr('Usage', 'Utilisation'),
              icon: CupertinoIcons.gauge,
              now: used == null ? '' : percent(used),
              onTap: () => _push(UsagePage(desk: _desk)),
            ),
            Entry(
              tr('Computers', 'Ordinateurs'),
              icon: CupertinoIcons.device_laptop,
              now: '1',
              onTap: () => _push(
                ListenableBuilder(
                  listenable: _desk,
                  builder: (context, _) => Cards(
                    tr('Computers', 'Ordinateurs'),
                    children: [
                      card(context, [
                        Entry(
                          _desk.mac.name,
                          icon: CupertinoIcons.device_laptop,
                          under: switch (_desk.line) {
                            Line.open => tr('Connected', 'Connecté'),
                            Line.connecting => tr('Connecting', 'Connexion en cours'),
                            Line.lost => tr('Disconnected', 'Déconnecté'),
                          },
                        ),
                      ]),
                      if (_desk.line == Line.lost)
                        card(context, [Entry(tr('Reconnect', 'Reconnecter'), onTap: _desk.retry)]),
                    ],
                  ),
                ),
              ),
            ),
          ]),
          card(context, [
            Entry(
              tr('Default model', 'Modèle par défaut'),
              icon: CupertinoIcons.chat_bubble,
              now: model == null ? tr('Last used', 'Dernier utilisé') : title(model, _desk.known),
              onTap: _model,
            ),
            Entry(
              tr('Access', 'Accès'),
              icon: CupertinoIcons.shield,
              now: _desk.choice<bool>('asks') == true
                  ? tr('Always ask', 'Toujours demander')
                  : tr('Approve for me', 'Approuver à ma place'),
              onTap: _access,
            ),
            Entry(
              tr('Memory and rules', 'Mémoire et règles'),
              icon: CupertinoIcons.book,
              onTap: () => _push(_Setup(desk: _desk, rules: true)),
            ),
            Entry(
              tr('MCP and skills', 'MCP et skills'),
              icon: CupertinoIcons.square_stack_3d_up,
              onTap: () => _push(_Setup(desk: _desk, rules: false)),
            ),
          ]),
          card(context, [
            Entry(
              tr('Notifications', 'Notifications'),
              icon: CupertinoIcons.bell,
              onTap: () => _push(_Notifications(_desk)),
            ),
            Entry(
              'Face ID',
              icon: CupertinoIcons.lock_shield,
              now: tr('Approvals', 'Autorisations'),
              onTap: () => _push(const _Face()),
            ),
            Entry(
              tr('Voice and dictation', 'Voix et dictée'),
              icon: CupertinoIcons.waveform,
              onTap: () => _push(_Speech(_desk)),
            ),
            Entry(
              tr('Appearance', 'Apparence'),
              icon: CupertinoIcons.sun_max,
              now: _look(look),
              onTap: () => _appearance(look),
            ),
          ]),
          card(context, [
            Press(
              onTap: _leave,
              child: Container(
                constraints: const BoxConstraints(minHeight: 50),
                alignment: Alignment.center,
                child: Text(
                  _desk.mac.demo
                      ? tr('Leave the demonstration', 'Quitter la démonstration')
                      : tr('Disconnect this iPhone', 'Délier cet iPhone'),
                  style: const TextStyle(fontWeight: FontWeight.w500, color: Look.red),
                ),
              ),
            ),
          ]),
        ],
      );
    },
  );
}

class _Notifications extends StatelessWidget {
  const _Notifications(this.desk);
  final Desk desk;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: desk,
    builder: (context, _) {
      final muted = desk.muted;
      return Cards(
        tr('Notifications', 'Notifications'),
        children: [
          card(context, [
            for (final (kind, name) in [
              ('approval', tr('An agent asks for approval', 'Un agent demande votre accord')),
              ('question', tr('An agent asks a question', 'Un agent pose une question')),
              ('done', tr('An agent has finished', 'Un agent a terminé')),
            ])
              Turn(name, !muted.contains(kind), (on) {
                desk.choose('muted', on ? [...muted.where((own) => own != kind)] : [...muted, kind]);
              }),
          ]),
          below(
            context,
            tr(
              'A notification only says this. The title and the text stay between your Mac and this iPhone.',
              'Une notification ne dit rien de plus. Le titre et le texte restent entre votre Mac et cet iPhone.',
            ),
          ),
          card(context, [
            Turn(
              tr('Follow on the lock screen', 'Suivre sur l’écran verrouillé'),
              desk.choice<bool>('followed') != false,
              (on) => desk.choose('followed', on ? null : false),
            ),
          ]),
          below(
            context,
            tr(
              'What you ask from this iPhone is followed there until it is done. Its text is encrypted on the way, but anyone who sees the locked iPhone can read it.',
              'Ce que vous demandez depuis cet iPhone s’y suit jusqu’à la fin. Son texte est chiffré en chemin, mais toute personne qui voit l’iPhone verrouillé peut le lire.',
            ),
          ),
        ],
      );
    },
  );
}

class _Face extends StatelessWidget {
  const _Face();
  @override
  Widget build(BuildContext context) => Cards(
    'Face ID',
    children: [
      above(context, tr('Always asked before', 'Toujours demandé avant de')),
      card(context, [
        Entry(tr('Approving a command', 'Autoriser une commande')),
        Entry(tr('Deleting a conversation', 'Supprimer une conversation')),
        Entry(tr('Saving on GitHub', 'Enregistrer sur GitHub')),
      ]),
      below(
        context,
        tr(
          'This cannot be turned off: a phone left open must not be able to act on your Mac.',
          'Cela ne se désactive pas : un téléphone laissé ouvert ne doit pas pouvoir agir sur votre Mac.',
        ),
      ),
    ],
  );
}

class _Speech extends StatelessWidget {
  const _Speech(this.desk);
  final Desk desk;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: desk,
    builder: (context, _) {
      final rate = desk.choice<num>('rate') ?? 1;
      return Cards(
        tr('Voice and dictation', 'Voix et dictée'),
        children: [
          above(context, tr('Speed of reading aloud', 'Vitesse de lecture à voix haute')),
          Pills(
            [tr('Slow', 'Lente'), tr('Normal', 'Normale'), tr('Fast', 'Rapide')],
            const [.8, 1, 1.2].indexOf(rate.toDouble()),
            (at) => desk.choose('rate', at == 1 ? null : const [.8, 1, 1.2][at]),
          ),
          below(
            context,
            tr(
              'Replies are read with the voices of the iPhone. Others can be added in its settings, under Accessibility, Spoken Content.',
              'Les réponses sont lues avec les voix de l’iPhone. D’autres s’ajoutent dans ses réglages, sous Accessibilité, Contenu énoncé.',
            ),
          ),
          above(context, tr('Dictation', 'Dictée')),
          card(context, [
            Entry(
              tr('Recognised on this iPhone', 'Reconnue sur cet iPhone'),
              under: tr(
                'In the language of the iPhone. Your voice goes nowhere.',
                'Dans la langue de l’iPhone. Votre voix n’est envoyée nulle part.',
              ),
            ),
          ]),
        ],
      );
    },
  );
}

/// What the agents of the Mac follow and can use. It changes on the Mac.
class _Setup extends StatefulWidget {
  const _Setup({required this.desk, required this.rules});
  final Desk desk;
  final bool rules;
  @override
  State<_Setup> createState() => _SetupState();
}

class _SetupState extends State<_Setup> {
  Json? _own;
  String? _wrong;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final own = await widget.desk.setup();
      if (mounted) setState(() => _own = own);
    } on Refused catch (error) {
      if (mounted) setState(() => _wrong = error.status == 403 ? older() : error.message);
    } on Unreachable {
      if (mounted) setState(() => _wrong = tr('Your Mac did not answer.', 'Votre Mac n’a pas répondu.'));
    }
  }

  List<Json> _all(String name) => (_own?[name] as List? ?? const <dynamic>[]).cast<Json>();

  @override
  Widget build(BuildContext context) => Cards(
    widget.rules ? tr('Memory and rules', 'Mémoire et règles') : tr('MCP and skills', 'MCP et skills'),
    children: [
      if (_wrong case final wrong?)
        Padding(
          padding: const EdgeInsets.only(top: 80),
          child: Text(
            wrong,
            textAlign: TextAlign.center,
            style: TextStyle(color: Look.of(context).soft),
          ),
        )
      else if (_own == null)
        const Padding(padding: EdgeInsets.only(top: 110), child: CupertinoActivityIndicator())
      else if (widget.rules)
        ..._rules(context)
      else
        ..._tools(context),
    ],
  );

  List<Widget> _rules(BuildContext context) {
    final rules = _all('rules');
    return [
      above(context, tr('Rules', 'Règles')),
      card(context, [
        if (rules.isEmpty) Entry(tr('None', 'Aucune')),
        for (final own in rules)
          Entry(
            own['name'] as String,
            onTap: () => Navigator.of(context).push(
              CupertinoPageRoute<void>(
                builder: (_) => Cards(
                  (own['name'] as String).split('/').last,
                  children: [Said(own['text'] as String? ?? '')],
                ),
              ),
            ),
          ),
      ]),
      below(
        context,
        tr(
          'The agents follow them in every conversation. Each project can add its own, on its page.',
          'Les agents les suivent dans toutes les conversations. Chaque projet peut ajouter les siennes, sur sa page.',
        ),
      ),
      above(context, tr('Memory', 'Mémoire')),
      below(
        context,
        tr(
          'What the agents remember stays on your Mac, and is managed there.',
          'Ce que les agents retiennent reste sur votre Mac, et se gère là-bas.',
        ),
      ),
    ];
  }

  static String _status(Object? own) => switch (own) {
    'connected' => tr('Connected', 'Connecté'),
    'pending' => tr('Starting', 'Démarre'),
    'disabled' => tr('Off', 'Désactivé'),
    'needs_auth' => tr('Sign in', 'À connecter'),
    _ => tr('Failed', 'En échec'),
  };

  List<Widget> _tools(BuildContext context) {
    final servers = _all('servers'), skills = _all('skills');
    return [
      above(context, 'MCP'),
      card(context, [
        if (servers.isEmpty) Entry(tr('None', 'Aucun')),
        for (final own in servers)
          Entry(own['title'] as String? ?? own['name'] as String, now: _status(own['status'])),
      ]),
      above(context, 'Skills'),
      card(context, [
        if (skills.isEmpty) Entry(tr('None', 'Aucune')),
        for (final own in skills) Entry(own['name'] as String, under: own['about'] as String?),
      ]),
      below(
        context,
        tr('They are added and removed on your Mac.', 'Ils s’ajoutent et se retirent sur votre Mac.'),
      ),
    ];
  }
}

/// What is said when the Mac does not know what is asked.
String older() => tr(
  'Update ArcCode on your Mac to see this here.',
  'Mettez à jour ArcCode sur votre Mac pour voir ceci ici.',
);
