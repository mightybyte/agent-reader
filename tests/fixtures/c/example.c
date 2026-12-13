/* example.c — a realistic C source exercising every reported kind. */

#include <stdio.h>
#include <stdlib.h>
#include "local.h"

#define MAX_SIZE 256
#define SQUARE(x) ((x) * (x))

/* A point in 2D space. */
struct Point {
    int x;
    int y;
};

/* A tagged union for shape kinds. */
enum ShapeKind {
    CIRCLE,
    RECTANGLE,
    TRIANGLE
};

/* A union for holding one of several value types. */
union Value {
    int as_int;
    float as_float;
    char as_char;
};

/* A function pointer type. */
typedef int (*CompareFn)(const void *, const void *);

/* A type alias for an unsigned integer. */
typedef unsigned int uint;

/* Forward declaration / prototype. */
double distance(struct Point a, struct Point b);

/* A function definition. */
int main(int argc, char **argv) {
    struct Point p = {0, 0};
    printf("hello\n");
    return 0;
}

/* A static helper function. */
static void helper(void) {
    /* nothing here */
}

/* A function with a complex signature. */
char *format_text(const char *fmt, ...) {
    return NULL;
}
