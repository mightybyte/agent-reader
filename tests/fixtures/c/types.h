/* types.h — a C header exercising declarations. */

#ifndef TYPES_H
#define TYPES_H

#include <stddef.h>

#define VERSION 2

typedef struct {
    int length;
    int capacity;
} Buffer;

typedef enum {
    STATE_IDLE,
    STATE_BUSY,
    STATE_DONE
} State;

enum Color {
    RED,
    GREEN,
    BLUE
};

struct Node {
    void *data;
    struct Node *next;
};

union Data {
    int i;
    void *p;
};

void init(Buffer *buf);
int process(Buffer *buf, int count);

#endif /* TYPES_H */
