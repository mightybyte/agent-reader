// Example.dart — a realistic Dart source exercising every reported kind.

import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';

export 'src/models.dart';

// A typedef.
typedef IntList = List<int>;
typedef Callback<T> = void Function(T value);

/// A class with fields and methods.
class Counter
{
  int _count = 0;
  final String name;

  Counter(this.name);

  void increment()
  {
    _count++;
  }

  int get value => _count;

  void reset() => _count = 0;
}

/// An abstract class.
abstract class Shape
{
  double area();
  double perimeter();
}

/// A class extending an abstract class.
class Square extends Shape
{
  final double side;

  Square(this.side);

  @override
  double area() => side * side;

  @override
  double perimeter() => 4 * side;
}

/// An enumeration.
enum Color
{
  red,
  green,
  blue,
}

/// A top-level function.
int add(int a, int b)
{
  return a + b;
}

/// An arrow-function style top-level function.
int double(int x) => x * 2;

/// An async function.
Future<void> main() async
{
  final counter = Counter('demo');
  counter.increment();
  print(counter.value);
  print(add(1, 2));
}

/// A class with a generic method.
class Container<T>
{
  final List<T> items = [];

  void add(T item)
  {
    items.add(item);
  }

  List<R> map<R>(R Function(T) f) => items.map(f).toList();
}
