import 'dart:async';
import 'dart:io';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:image_picker/image_picker.dart';

import 'look.dart';
import 'mic.dart';
import 'words.dart';

/// What the user is about to send.
class Draft extends ChangeNotifier {
  Draft() {
    text.addListener(notifyListeners);
    mic.addListener(notifyListeners);
  }
  final text = TextEditingController();
  final focus = FocusNode();
  late final mic = Mic(text);
  final images = <File>[];

  String get words => text.text.trim();
  bool get sideQuestion => RegExp(r'^/btw(?:\s|$)').hasMatch(words);
  bool get empty => words.isEmpty && images.isEmpty;

  void write(String own) {
    text.value = TextEditingValue(
      text: own,
      selection: TextSelection.collapsed(offset: own.length),
    );
    focus.requestFocus();
  }

  void clear() {
    text.clear();
    images.clear();
    notifyListeners();
  }

  void drop(File own) {
    images.remove(own);
    notifyListeners();
  }

  Future<void> pick([ImageSource source = ImageSource.gallery]) async {
    const side = 2000.0;
    final picker = ImagePicker();
    final found = source == ImageSource.camera
        ? [?await picker.pickImage(source: source, maxWidth: side, maxHeight: side, imageQuality: 85)]
        : await picker.pickMultiImage(maxWidth: side, maxHeight: side, imageQuality: 85, limit: 5);
    if (_over) return;
    images.addAll(found.map((own) => File(own.path)));
    notifyListeners();
  }

  bool _over = false;

  @override
  void dispose() {
    _over = true;
    mic.dispose();
    text.dispose();
    focus.dispose();
    super.dispose();
  }
}

/// The card where the user writes, with the model that answers.
class Composer extends StatelessWidget {
  const Composer({
    super.key,
    required this.draft,
    required this.hint,
    required this.model,
    required this.level,
    required this.onModel,
    required this.onSend,
    this.onStop,
    this.busy = false,
    this.autofocus = false,
  });
  final Draft draft;
  final String hint, model, level;
  final VoidCallback? onModel;
  final VoidCallback onSend;

  /// Offered while nothing is written.
  final VoidCallback? onStop;
  final bool busy, autofocus;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Container(
      margin: const EdgeInsets.symmetric(horizontal: 12),
      padding: const EdgeInsets.fromLTRB(8, 4, 8, 8),
      decoration: BoxDecoration(
        color: look.paper,
        border: Border.all(color: look.line),
        borderRadius: BorderRadius.circular(28),
        boxShadow: const [BoxShadow(color: Color(0x12000000), blurRadius: 22, offset: Offset(0, 6))],
      ),
      child: ListenableBuilder(
        listenable: draft,
        builder: (context, _) {
          final stops = draft.empty && onStop != null;
          return Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (draft.images.isNotEmpty) Pictures(draft.images, draft.drop),
              CupertinoTextField.borderless(
                controller: draft.text,
                focusNode: draft.focus,
                autofocus: autofocus,
                minLines: 1,
                maxLines: 7,
                textCapitalization: TextCapitalization.sentences,
                padding: const EdgeInsets.fromLTRB(10, 10, 10, 6),
                placeholder: draft.mic.active ? tr('Speak', 'Parlez') : hint,
                placeholderStyle: TextStyle(color: look.soft),
                style: TextStyle(fontSize: 17, height: 1.35, color: look.ink),
              ),
              Row(
                children: [
                  Press(
                    onTap: () => _add(context),
                    label: tr('Add pictures', 'Ajouter des images'),
                    child: SizedBox(
                      width: 44,
                      height: 44,
                      child: Icon(CupertinoIcons.plus, size: 23, color: look.ink),
                    ),
                  ),
                  Expanded(
                    child: Align(alignment: Alignment.centerLeft, child: _model(look)),
                  ),
                  MicButton(draft.mic),
                  const SizedBox(width: 6),
                  Round(
                    stops ? CupertinoIcons.stop_fill : CupertinoIcons.arrow_up,
                    stops ? tr('Stop the agent', 'Arrêter l’agent') : tr('Send', 'Envoyer'),
                    stops
                        ? onStop
                        : draft.empty || busy
                        ? null
                        : onSend,
                    dark: true,
                  ),
                ],
              ),
            ],
          );
        },
      ),
    );
  }

  Widget _model(Look look) => Press(
    onTap: onModel,
    label: tr('Model: $model $level', 'Modèle : $model $level'),
    child: ExcludeSemantics(
      child: Container(
        height: 44,
        padding: const EdgeInsets.symmetric(horizontal: 6),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Flexible(
              child: Text.rich(
                TextSpan(
                  text: model,
                  style: const TextStyle(fontWeight: FontWeight.w500),
                  children: [
                    if (level.isNotEmpty)
                      TextSpan(
                        text: ' $level',
                        style: TextStyle(color: look.soft, fontWeight: FontWeight.w400),
                      ),
                  ],
                ),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(fontSize: 15),
              ),
            ),
            const SizedBox(width: 5),
            Icon(CupertinoIcons.chevron_down, size: 13, color: look.soft),
          ],
        ),
      ),
    ),
  );

  Future<void> _add(BuildContext context) async {
    final source = await sheet<ImageSource>(
      context,
      (context) => Padding(
        padding: const EdgeInsets.fromLTRB(16, 20, 16, 0),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Wide(
              tr('Take a picture', 'Prendre une photo'),
              () => Navigator.of(context).pop(ImageSource.camera),
              icon: CupertinoIcons.camera,
            ),
            const SizedBox(height: 10),
            Wide(
              tr('Choose pictures', 'Choisir des images'),
              () => Navigator.of(context).pop(ImageSource.gallery),
              icon: CupertinoIcons.photo,
            ),
          ],
        ),
      ),
    );
    if (source != null) await draft.pick(source);
  }
}

/// Pictures about to be sent.
class Pictures extends StatelessWidget {
  const Pictures(this.all, this.onRemove, {super.key});
  final List<File> all;
  final void Function(File) onRemove;

  @override
  Widget build(BuildContext context) => SizedBox(
    height: 76,
    child: ListView(
      scrollDirection: Axis.horizontal,
      padding: const EdgeInsets.fromLTRB(6, 8, 6, 4),
      children: [
        for (final own in all)
          Press(
            onTap: () => onRemove(own),
            label: tr('Remove this picture', 'Retirer cette image'),
            child: Padding(
              padding: const EdgeInsets.only(right: 8),
              child: Stack(
                alignment: Alignment.topRight,
                children: [
                  ClipRRect(
                    borderRadius: BorderRadius.circular(14),
                    child: Image.file(own, width: 64, height: 64, cacheWidth: 200, fit: BoxFit.cover),
                  ),
                  const Padding(
                    padding: EdgeInsets.all(3),
                    child: Icon(CupertinoIcons.xmark_circle_fill, size: 20, color: Color(0xE6FFFFFF)),
                  ),
                ],
              ),
            ),
          ),
      ],
    ),
  );
}
