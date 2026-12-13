// Kotlin fixture: exercises every declaration kind the summarizer reports.

package com.example.demo

import java.util.List
import java.util.Map

/**
 * A class with nested members.
 */
class Foo(
    val name: String,
    private val id: Int
) : Comparable<Foo> {

    companion object {
        const val VERSION: Int = 1
    }

    fun greet(): String {
        return "Hello, $name"
    }

    override fun compareTo(other: Foo): Int {
        return id.compareTo(other.id)
    }
}

interface Bar {
    fun doSomething(): Boolean
}

object Singleton {
    val instance: Singleton = Singleton
    fun reset() {}
}

enum class Color(val rgb: Int) {
    RED(0xFF0000),
    GREEN(0x00FF00),
    BLUE(0x0000FF)
}

typealias StringList = List<String>

fun add(a: Int, b: Int): Int = a + b

fun main() {
    val s = "class Fake {}"
    println(s)
}
