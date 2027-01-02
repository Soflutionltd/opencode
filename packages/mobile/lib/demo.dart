import 'dart:async';

import 'mac.dart';
import 'words.dart';

/// A Mac that does not exist, to try the app and to show it.
class DemoMac extends Mac {
  final _events = StreamController<Json>.broadcast();
  final _timers = <Timer>[];
  late final List<Json> _sessions;
  final _messages = <String, List<Json>>{};
  final _asked = <String, Json>{};
  final _inbox = <String, List<Json>>{};

  /// What the last work of a conversation changed.
  final _changes = <String, List<Json>>{};
  late final List<Json> _points;
  var _count = 0;

  static const _shop = 'shop', _app = 'app', _none = 'scratch-demo', _passing = 'scratch-passing-demo';
  static const _opus = {'id': 'opus', 'providerID': 'claude-agent', 'variant': 'medium'};

  @override
  String get name => 'MacBook Pro';
  @override
  bool get demo => true;

  int _before(int minutes) => DateTime.now().subtract(Duration(minutes: minutes)).millisecondsSinceEpoch;
  String _id(String kind) => '${kind}_demo${_count++}';

  Json _session(String id, String project, String title, int minutes, {String? last, bool unread = false}) =>
      {
        'id': id,
        'title': title,
        'projectID': project,
        'directory': '/demo/$project',
        'chat': project == _none || project == _passing,
        'passing': project == _passing,
        'model': _opus,
        'updated': _before(minutes),
        'idle': _before(minutes),
        'running': false,
        'unread': unread,
        'waiting': <Json>[],
        'preview': {'text': last ?? '', 'error': null},
      };

  Json _user(String text) => {'id': _id('msg'), 'type': 'user', 'text': text};
  Json _said(List<Json> content) => {'id': _id('msg'), 'type': 'assistant', 'content': content};
  Json _text(String text) => {'type': 'text', 'text': text};
  Json _tool(String name, Json input, [String status = 'completed']) => {
    'type': 'tool',
    'id': _id('call'),
    'name': name,
    'state': {'status': status, 'input': input},
  };

  DemoMac() {
    final faster = tr(
      'The page now opens in 0.4 s instead of 1.9 s.',
      'La page s’ouvre maintenant en 0,4 s au lieu de 1,9 s.',
    );
    final cards = tr('The three cards are in place.', 'Les trois cartes sont en place.');
    _sessions = [
      _session('pay', _shop, tr('Pay in three parts', 'Paiement en trois fois'), 4),
      _session('evening', _app, tr('Evening reminders', 'Notifications du soir'), 12),
      _session(
        'cart',
        _shop,
        tr('Faster cart page', 'Page panier plus rapide'),
        32,
        last: faster,
        unread: true,
      ),
      _session('welcome', _app, tr('Welcome screen', 'Écran d’accueil'), 70, last: cards, unread: true),
      _session('codes', _shop, tr('Promo codes', 'Codes promo'), 1500),
      _session('trip', _none, tr('Four days in Tuscany', 'Quatre jours en Toscane'), 1600),
      _session('letter', _none, tr('Letter to the landlord', 'Lettre au propriétaire'), 3000),
    ];
    final migrate = _tool('shell', {
      'command': 'npm run migrate -- --env staging',
      'description': tr(
        'To add the two columns to the trial database.',
        'Pour ajouter les deux colonnes dans la base d’essai.',
      ),
    }, 'running');
    _messages['pay'] = [
      _user(
        tr(
          'Let people pay in three parts, from €100.',
          'Ajoute le paiement en trois fois, à partir de 100 €.',
        ),
      ),
      _said([
        _tool('read', {'path': 'checkout.ts'}),
        _tool('edit', {'path': 'schedule.ts'}),
        _text(
          tr(
            'The dates and amounts are computed. Two columns are still missing in the trial database.',
            'Le calcul des échéances est prêt. Il reste à ajouter deux colonnes dans la base d’essai.',
          ),
        ),
        migrate,
      ]),
    ];
    _wait('pay', {
      'id': 'per_demo',
      'sessionID': 'pay',
      'action': 'shell',
      'resources': ['npm run migrate -- --env staging'],
      'metadata': {'command': 'npm run migrate -- --env staging'},
      'source': {'type': 'tool', 'id': migrate['id']},
    }, true);
    _messages['evening'] = [
      _user(tr('Add a reminder in the evening.', 'Ajoute un rappel le soir.')),
      _said([
        _tool('edit', {'path': 'reminders.dart'}),
        _text(
          tr(
            'The reminder works. I still need the usual hour, which everyone can change later.',
            'Le rappel fonctionne. Il me manque l’heure d’envoi par défaut, que chacun pourra changer ensuite.',
          ),
        ),
      ]),
    ];
    Json option(String label, String about) => {'value': label, 'label': label, 'description': about};
    _wait('evening', {
      'id': 'frm_demo',
      'sessionID': 'evening',
      'fields': [
        {
          'key': 'hour',
          'type': 'string',
          'description': tr(
            'When should the reminder be sent?',
            'À quelle heure envoyer le rappel par défaut ?',
          ),
          'custom': true,
          'options': [
            option(tr('6 pm', '18 h'), tr('Before dinner', 'Avant le dîner')),
            option(
              tr('8 pm (recommended)', '20 h (recommandé)'),
              tr('Once the day is over', 'Quand la journée est finie'),
            ),
            option(tr('No reminder', 'Pas de rappel'), tr('Everyone turns it on', 'Chacun l’active')),
          ],
        },
      ],
    }, false);
    _messages['cart'] = [
      _user(tr('The cart page is slow. Find out why.', 'La page panier est lente. Trouve pourquoi.')),
      _said([
        _tool('read', {'path': 'cart.ts'}),
        _tool('read', {'path': 'images.ts'}),
        _tool('edit', {'path': 'images.ts'}),
        _tool('shell', {'command': 'npm test', 'description': tr('Run the tests', 'Lance les tests')}),
        _text(
          '$faster\n\n- ${tr('Pictures load **when they are seen**.', 'Les images se chargent **quand on les voit**.')}'
          '\n- ${tr('The 42 tests pass.', 'Les 42 tests passent.')}',
        ),
      ]),
    ];
    _changes['cart'] = [
      _change('src/Cart.svelte', 4, 3, _patch),
      _change(
        'src/images.ts',
        16,
        61,
        '@@ -0,0 +1,3 @@\n+export function lazy(at: number) {\n+  return at > 2;\n+}\n',
      ),
    ];
    _messages['welcome'] = [
      _user(tr('Draw the welcome screen.', 'Dessine l’écran d’accueil.')),
      _said([_text(cards)]),
    ];
    _messages['codes'] = [
      _user(tr('Check the promo codes.', 'Vérifie les codes promo.')),
      _said([_text(tr('The three cases are covered.', 'Les trois cas sont couverts.'))]),
    ];
    _messages['trip'] = [
      _user(
        tr(
          'Four days in Tuscany in April, without a car. We like walking and good food.',
          'Quatre jours en Toscane en avril, sans voiture. On aime marcher et bien manger.',
        ),
      ),
      _said([
        _tool('websearch', {'pattern': tr('Trains in Tuscany', 'Trains en Toscane')}),
        _text(
          tr(
            'Without a car, I would stay in two places: **Florence**, then **Lucca**.\n\n| Day | Where | What |\n|---|---|---|\n| 1 | Florence | Oltrarno on foot |\n| 2 | Fiesole | Quarry path |\n| 3 | Lucca | Walk on the walls |\n| 4 | Collodi | Garden and lunch |\n\nBook the Sunday lunch early.',
            'Sans voiture, je resterais à deux endroits : **Florence**, puis **Lucques**.\n\n| Jour | Où | À faire |\n|---|---|---|\n| 1 | Florence | Oltrarno à pied |\n| 2 | Fiesole | Sentier des carrières |\n| 3 | Lucques | Tour des remparts |\n| 4 | Collodi | Jardin et déjeuner |\n\nRéservez tôt le déjeuner du dimanche.',
          ),
        ),
      ]),
    ];
    _messages['letter'] = [
      _user(tr('Write a letter about the heating.', 'Écris une lettre à propos du chauffage.')),
      _said([_text(tr('Here is a short, polite version.', 'Voici une version courte et polie.'))]),
    ];
    _points = [
      {
        'id': 'pnt_demo',
        'sessionID': 'cart',
        'title': tr('Faster cart page', 'Page panier plus rapide'),
        'question': tr('Do the same on the product page?', 'Faire pareil sur la page produit ?'),
        'context': tr(
          'It has the same slow pictures. I advise doing it now.',
          'Elle a les mêmes images lentes. Je conseille de le faire maintenant.',
        ),
        'options': [tr('Yes', 'Oui'), tr('Later', 'Plus tard')],
      },
      {
        'id': 'pnt_demo_2',
        'sessionID': 'cart',
        'title': tr('Faster cart page', 'Page panier plus rapide'),
        'question': tr('Keep the old pictures?', 'Garder les anciennes images ?'),
        'context': tr('They take 40 MB and nothing uses them.', 'Elles prennent 40 Mo et ne servent plus.'),
        'options': [tr('Remove them', 'Les supprimer'), tr('Keep them', 'Les garder')],
      },
    ];
  }

  Json _of(String id) =>
      _sessions.firstWhere((own) => own['id'] == id, orElse: () => throw Refused(404, 'Not found'));

  void _wait(String id, Json asked, bool permission) {
    _asked[id] = asked;
    _of(id)
      ..['running'] = true
      ..['waiting'] = [
        {
          'kind': permission ? 'permission' : 'form',
          'id': asked['id'],
          'sessionID': id,
          'text': permission
              ? (asked['resources'] as List).first
              : ((asked['fields'] as List).first as Json)['description'],
          if (!permission) 'field': (asked['fields'] as List).first,
        },
      ];
  }

  void _tell(String id) {
    if (!_events.isClosed) {
      _events.add({
        'type': 'session.updated',
        'data': {'sessionID': id},
      });
    }
  }

  Never _missing() => throw Refused(404, 'Not found');

  /// Gives the agent what waited while it worked.
  void _deliver(String id) {
    final waited = _inbox.remove(id);
    if (waited == null) return;
    for (final own in waited) {
      _messages[id]!.add({..._user((own['payload'] as Json)['text'] as String), 'id': own['id']});
    }
    _reply(id, tr('Noted, I take it into account.', 'C’est noté, j’en tiens compte.'));
  }

  static Json _change(String file, int added, int deleted, String patch) => {
    'file': file,
    'additions': added,
    'deletions': deleted,
    'status': 'modified',
    'patch': 'diff --git a/$file b/$file\n--- a/$file\n+++ b/$file\n$patch',
  };

  static const _patch = '''
@@ -12,6 +12,7 @@
 <ul class="cart">
-  {#each lines as line}
-    <img src={line.picture} />
+  {#each lines as line, at}
+    <img src={line.picture} loading={at > 2 ? "lazy" : "eager"} />
+    <Price {line} />
   {/each}
 </ul>
 <Total {lines} />
@@ -40,3 +41,3 @@
 <style>
-  .cart { gap: 8px; }
+  .cart { gap: 20px; }
 </style>
''';

  /// The files of the shop.
  static const _tree = {
    '': ['src/', 'AGENTS.md', 'package.json'],
    'src': ['Cart.svelte', 'images.ts'],
  };

  static Json _open(String path) {
    final all = _tree[path];
    if (all != null) {
      return {
        'entries': [
          for (final name in all) {'name': name.replaceAll('/', ''), 'folder': name.endsWith('/')},
        ],
      };
    }
    final text = switch (path) {
      'AGENTS.md' => tr(
        '# The shop\n\n- Prices are in cents.\n- Run `npm test` before you finish.\n- Never touch the real orders.',
        '# La boutique\n\n- Les prix sont en centimes.\n- Lance `npm test` avant de finir.\n- Ne touche jamais aux vraies commandes.',
      ),
      'package.json' => '{\n  "name": "shop",\n  "scripts": {\n    "test": "vitest"\n  }\n}',
      'src/images.ts' => 'export function lazy(at: number) {\n  return at > 2;\n}',
      'src/Cart.svelte' =>
        '<ul class="cart">\n  {#each lines as line, at}\n    <Price {line} />\n  {/each}\n</ul>',
      _ => throw Refused(404, 'Not found'),
    };
    return {'text': text, 'size': text.length, 'cut': false};
  }

  /// Answers a few words at a time, as a model does.
  void _reply(String id, String text) {
    final own = _of(id)
      ..['running'] = true
      ..['updated'] = _before(0);
    final part = _text('');
    final words = text.split(' ');
    var at = 0;
    _messages.putIfAbsent(id, () => []).add(_said([part]));
    _tell(id);
    _timers.add(
      Timer.periodic(const Duration(milliseconds: 90), (timer) {
        if (own['running'] != true || at == words.length) {
          timer.cancel();
          own
            ..['running'] = false
            ..['preview'] = {'text': part['text'], 'error': null};
          _deliver(id);
        } else {
          part['text'] = '${part['text']}${at == 0 ? '' : ' '}${words[at++]}';
        }
        _tell(id);
      }),
    );
  }

  @override
  Stream<Json> follow() async* {
    yield {'type': 'server.connected'};
    yield* _events.stream;
  }

  Json _setup() => {
    'access': 'review',
    'rules': [
      {
        'name': '~/.config/opencode/AGENTS.md',
        'text': tr(
          '# Rules\n\n- Answer in English, in simple words.\n- Run the tests before saying it is done.',
          '# Règles\n\n- Réponds en français, avec des mots simples.\n- Lance les tests avant de dire que c’est fini.',
        ),
      },
    ],
    'servers': [
      {'name': 'docs', 'title': 'Context7', 'status': 'connected'},
      {'name': 'design', 'title': 'Figma', 'status': 'needs_auth'},
    ],
    'skills': [
      {
        'name': 'release-notes',
        'about': tr('Writes what changed in a version.', 'Écrit ce qui change dans une version.'),
      },
    ],
  };

  List<Json> _limits() {
    int later(int minutes) => DateTime.now().add(Duration(minutes: minutes)).millisecondsSinceEpoch ~/ 1000;
    Json window(int minutes, num used, int reset) => {
      'id': minutes == 10080 ? 'week' : 'session',
      'minutes': minutes,
      'used': used,
      'reset': later(reset),
      'scope': null,
    };
    return [
      {
        'provider': 'claude-agent',
        'maker': 'Anthropic',
        'windows': [window(300, 41, 130), window(10080, 63, 4300)],
      },
      {
        'provider': 'openai',
        'maker': 'OpenAI',
        'windows': [window(300, 12, 200), window(10080, 28, 7100)],
      },
    ];
  }

  Json _spent(int days) {
    final now = DateTime.now();
    final first = DateTime(now.year, now.month, now.day - days + 1);
    return {
      'total': {'all': days * 1800000, 'conversations': 6},
      'buckets': [
        for (var at = 0; at < days; at++)
          {
            'at': DateTime(first.year, first.month, first.day + at).millisecondsSinceEpoch,
            'makers': {
              if (at % 7 < 5 && at * 7 % 11 > 5 - at * 6 ~/ days)
                'Anthropic': {'all': 1000 + at * 37 % 90 * (at + 9)},
            },
          },
      ],
      'projects': [
        {'name': tr('Shop', 'Boutique'), 'all': 58},
        {'name': tr('Mobile app', 'App mobile'), 'all': 27},
        {'name': null, 'all': 15},
      ],
    };
  }

  @override
  Future<dynamic> ask(String method, String path, [Object? body]) async {
    final parts = Uri.parse(path).pathSegments;
    final said = body is Json ? body : const <String, dynamic>{};
    final id = parts.length > 2 ? parts[2] : '';
    switch ((method, parts)) {
      case ('GET', [_, 'experimental', 'phone', 'home']):
        _sessions.sort((a, b) => (b['updated'] as int).compareTo(a['updated'] as int));
        return {
          'data': {
            'sessions': [..._sessions.where((own) => own['archived'] != true)],
            'points': _points,
            'projects': [
              {'id': _shop, 'canonical': '/demo/$_shop', 'name': tr('Shop', 'Boutique')},
              {'id': _app, 'canonical': '/demo/$_app', 'name': tr('Mobile app', 'App mobile')},
            ],
          },
        };
      case ('GET', [_, 'model', ...]):
        const levels = [
          {'id': 'low'},
          {'id': 'medium'},
          {'id': 'high'},
          {'id': 'max'},
        ];
        const claude = 'claude-agent';
        return {
          'data': const [
            {'id': 'fable', 'providerID': claude, 'name': 'Claude Fable 5.2', 'variants': levels},
            {'id': 'opus', 'providerID': claude, 'name': 'Claude Opus 5.6', 'variants': levels},
            {'id': 'sonnet', 'providerID': claude, 'name': 'Claude Sonnet 5.6', 'variants': levels},
            {'id': 'haiku', 'providerID': claude, 'name': 'Claude Haiku 5.5', 'variants': levels},
            {'id': 'gpt-6.3-astra', 'providerID': 'openai', 'name': 'GPT-6.3 Astra', 'variants': levels},
          ],
        };
      case ('POST', [_, 'experimental', 'location', 'scratch']):
        return {'directory': '/demo/${path.endsWith('passing=true') ? _passing : _none}'};
      case ('GET', [_, 'experimental', 'phone', 'setup']):
        return {'data': _setup()};
      case ('GET', [_, 'experimental', 'limits']):
        return {'data': _limits()};
      case ('GET', [_, 'experimental', 'spent']):
        return {'data': _spent(int.parse(Uri.parse(path).queryParameters['days']!))};
      case ('GET', [_, _, 'phone', 'project', _, 'branch']):
        return {
          'data': {'git': true, 'branch': 'main'},
        };
      case ('GET', [_, _, 'phone', 'project', _, 'files']):
        return {'data': _open(Uri.parse(path).queryParameters['path'] ?? '')};
      case ('POST', [_, _, 'phone', 'project', final own, 'copy']):
        return {'directory': '/demo/$own'};
      case ('POST', [_, _, 'phone', 'session', _, 'guard']):
        return null;
      case ('POST', [_, _, 'phone', 'session', final own, 'project']):
        _of(own)
          ..['projectID'] = said['projectID']
          ..['chat'] = false;
        _tell(own);
        return null;
      case ('GET', [_, 'session', _, 'diff']):
        return {'data': _of(id)['revert'] == null ? _changes[id] ?? const <dynamic>[] : const <dynamic>[]};
      case ('POST', [_, 'session', _, 'revert', 'stage']):
        _of(id)['revert'] = said['messageID'];
        _tell(id);
        return null;
      case ('DELETE', [_, 'session', _, 'revert']):
        _of(id)['revert'] = null;
        _tell(id);
        return null;
      case ('POST', [_, 'session', _, 'model']):
        _of(id)['model'] = said['model'];
        _tell(id);
        return null;
      case ('GET', [_, 'session', _, 'inbox']):
        return {'data': _inbox[id] ?? const <dynamic>[]};
      case ('POST', [_, 'experimental', 'phone', 'session', final session, 'btw']):
        _of(session);
        return {
          'data': {
            'text': tr(
              'Demo: side questions stay outside the conversation.',
              'Démo : les questions parallèles restent en dehors de la conversation.',
            ),
          },
        };
      case ('PATCH', [_, 'session', _, 'inbox', final selected]):
        final pending = _inbox[id];
        final index = pending?.indexWhere((message) => message['id'] == selected) ?? -1;
        if (pending == null || index < 0 || said['delivery'] != 'steer') _missing();
        final item = pending.removeAt(index);
        if (pending.isEmpty) _inbox.remove(id);
        _messages[id]!.add({..._user((item['payload'] as Json)['text'] as String), 'id': selected});
        _tell(id);
        return null;
      case ('DELETE', [_, 'session', _, 'inbox', final own]):
        _inbox[id]?.removeWhere((message) => message['id'] == own);
        _tell(id);
        return null;
      case ('PATCH', [_, 'experimental', 'phone', 'session', final own]):
        _of(own).addAll(said);
        _tell(own);
        return null;
      case ('DELETE', [_, 'session', _]):
        _sessions.remove(_of(id));
        _messages.remove(id);
        _inbox.remove(id);
        _asked.remove(id);
        _tell(id);
        return null;
      case ('POST', [_, 'experimental', 'point']):
        final answers = (said['answers'] as List).cast<Json>();
        final points = [
          for (final own in answers)
            _points.firstWhere((point) => point['id'] == own['id'], orElse: _missing),
        ];
        _points.removeWhere(points.contains);
        final session = points.first['sessionID'] as String;
        final text = [
          for (final (at, own) in answers.indexed) '> ${points[at]['question']}\n\n${own['text']}',
        ];
        _messages[session]!.add(_user(text.join('\n\n')));
        _reply(session, tr('Understood, I take care of it.', 'Entendu, je m’en occupe.'));
        _tell(session);
        return null;
      case (_, [_, 'experimental', 'point', final own, ...]):
        final point = _points.firstWhere((point) => point['id'] == own, orElse: _missing);
        if (method == 'PUT') {
          point['later'] = said['later'];
          _tell(point['sessionID'] as String);
          return null;
        }
        _points.remove(point);
        final session = point['sessionID'] as String;
        if (method == 'POST') {
          _messages[session]!.add(_user('> ${point['question']}\n\n${said['text']}'));
          _reply(session, tr('Understood, I take care of it.', 'Entendu, je m’en occupe.'));
        }
        _tell(session);
        return null;
      case ('GET', [_, 'session', _, 'message']):
        return {'data': (_messages[id] ?? []).reversed.toList()};
      case ('GET', [_, 'session', _, 'permission' || 'form']):
        return {
          'data': [?_asked[id]],
        };
      case ('POST', [_, 'session']):
        final made = said['id'] as String;
        final project = ((said['location'] as Json)['directory'] as String).split('/').last;
        _sessions.add({..._session(made, project, '', 0), 'model': ?said['model']});
        return {
          'data': {'id': made},
        };
      case ('POST', [_, 'session', _, 'prompt']):
        final text = said['text'] as String;
        final own = _of(id);
        if (own['running'] == true) {
          _inbox.putIfAbsent(id, () => []).add({
            'id': said['id'],
            'delivery': said['delivery'] ?? 'queue',
            'type': 'user',
            'payload': {'text': text},
          });
          _tell(id);
          return null;
        }
        final all = _messages.putIfAbsent(id, () => []);
        final back = all.indexWhere((message) => message['id'] == own['revert']);
        if (back >= 0) all.removeRange(back, all.length);
        own['revert'] = null;
        _changes.remove(id);
        all.add({..._user(text), 'id': said['id']});
        if (own['title'] == '') {
          own['title'] = text.length > 40 ? '${text.substring(0, 40)}…' : text;
        }
        _reply(
          id,
          tr(
            'This is a demonstration, so no agent works here. With your own Mac, it would now read your project, make the change and tell you what it did.',
            'Ceci est une démonstration : aucun agent ne travaille ici. Avec votre Mac, il lirait maintenant votre projet, ferait la modification et vous dirait ce qu’il a fait.',
          ),
        );
        return null;
      case ('POST', [_, 'session', _, 'view']):
        _of(id)['unread'] = false;
        _tell(id);
        return null;
      case ('POST', [_, 'session', _, 'interrupt']):
        _of(id)['running'] = false;
        _tell(id);
        return null;
      case ('POST', [_, 'session', _, 'permission' || 'form', _, 'reply']):
        _asked.remove(id);
        _of(id)['waiting'] = <Json>[];
        final refused = said['decision'] == 'reject';
        for (final own in _messages[id]!.expand((own) => own['content'] as List? ?? const <dynamic>[])) {
          final state = (own as Json)['state'];
          if (state is Json && state['status'] == 'running') {
            state['status'] = refused ? 'error' : 'completed';
          }
        }
        _reply(
          id,
          refused
              ? tr('Understood, I leave the database as it is.', 'Entendu, je laisse la base comme elle est.')
              : parts[3] == 'form'
              ? tr(
                  'Noted. The reminder is set, and the tests pass.',
                  'C’est noté. Le rappel est réglé et les tests passent.',
                )
              : tr(
                  'The two columns are there. Paying in three parts now works on the trial shop.',
                  'Les deux colonnes sont en place. Le paiement en trois fois fonctionne sur la boutique d’essai.',
                ),
        );
        return null;
    }
    throw Refused(404, 'Not in the demonstration');
  }

  @override
  void close() {
    for (final timer in _timers) {
      timer.cancel();
    }
    _events.close();
  }
}
