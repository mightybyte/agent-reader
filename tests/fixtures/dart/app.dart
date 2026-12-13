import 'package:flutter/material.dart';

typedef Callback = void Function(int);

class Widget {
  String title;
  Widget(this.title);
}

enum Color { red, green, blue }

void main() {
  print('Hello Dart');
}

class App extends Widget {
  App() : super('App');
}
