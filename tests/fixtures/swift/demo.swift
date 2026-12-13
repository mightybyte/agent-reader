// Swift fixture: exercises every declaration kind the summarizer reports.

import Foundation
import UIKit

/// A struct with nested members.
struct Point {
    var x: Double
    var y: Double

    func distance(to other: Point) -> Double {
        let dx = x - other.x
        let dy = y - other.y
        return (dx * dx + dy * dy).squareRoot()
    }

    mutating func moveBy(dx: Double, dy: Double) {
        x += dx
        y += dy
    }
}

class Animal {
    var name: String

    init(name: String) {
        self.name = name
    }

    func speak() -> String {
        return "..."
    }
}

enum Direction {
    case north, south, east, west

    func isVertical() -> Bool {
        switch self {
        case .north, .south: return true
        default: return false
        }
    }
}

protocol Drawable {
    func draw() -> Void
}

typealias ID = String

func add(_ a: Int, _ b: Int) -> Int {
    return a + b
}

let greeting = "struct Fake {}"
