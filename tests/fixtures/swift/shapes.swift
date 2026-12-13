import Foundation

struct Point {
    var x: Double
    var y: Double
}

class Shape {
    func area() -> Double {
        return 0.0
    }

    func describe() -> String {
        return "A shape"
    }
}

enum Direction {
    case north, south, east, west
}

protocol Drawable {
    func draw()
}

typealias Coordinate = Point
