#include <stdlib.h>
#include <pthread.h>

static pthread_t owner;
static int has_output;
static char message[] = "alternate library\n";
static char empty[] = "";

int StataSO_Main(int argc, char **argv) {
    owner = pthread_self();
    return 0;
}

int StataSO_Execute(const char *command, int echo) {
    has_output = 1;
    return 0;
}

char *StataSO_GetOutputBuffer(void) {
    if (!pthread_equal(owner, pthread_self())) abort();
    if (!has_output) return empty;
    has_output = 0;
    return message;
}

void StataSO_ClearOutputBuffer(void) { has_output = 0; }
void StataSO_SetOutputBufferSz(size_t size) { abort(); }
void StataSO_SetBreak(void) {}
void StataSO_Shutdown(void) {}
