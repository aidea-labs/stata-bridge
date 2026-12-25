#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;

// Stata plugin ABI 3.0. The probes do not use Stata callbacks.
int pginit(void *callbacks) {
    (void)callbacks;
    return 3;
}

static int denied(int error) {
    return error == EPERM || error == EACCES;
}

static int read_probe(const char *path, int expected) {
    int fd = open(path, O_RDONLY);
    if (fd == -1)
        return expected == -1 && denied(errno) ? 0 : 901;

    unsigned char byte;
    ssize_t count = read(fd, &byte, 1);
    close(fd);
    return count == 1 && byte == expected ? 0 : 902;
}

static int process_probe(void) {
    pid_t child = fork();
    if (child == 0)
        _exit(0);
    if (child > 0) {
        waitpid(child, NULL, 0);
        return 903;
    }
    if (!denied(errno))
        return 904;

    char *argv[] = {"/usr/bin/true", NULL};
    int result = posix_spawn(&child, argv[0], NULL, NULL, argv, environ);
    if (result == 0)
        waitpid(child, NULL, 0);
    if (!denied(result))
        return 905;
    execve(argv[0], argv, environ);
    return denied(errno) ? 0 : 917;
}

static int connect_probe(const char *port) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd == -1)
        return denied(errno) ? 0 : 906;

    struct sockaddr_in address = {
        .sin_len = sizeof(address),
        .sin_family = AF_INET,
        .sin_port = htons(atoi(port)),
        .sin_addr.s_addr = htonl(INADDR_LOOPBACK),
    };
    int result = connect(fd, (struct sockaddr *)&address, sizeof(address));
    int error = errno;
    close(fd);
    return result == -1 && denied(error) ? 0 : 907;
}

static int file_limit_probe(const char *path) {
    char block[4096] = {0};
    struct rlimit limit;
    if (getrlimit(RLIMIT_FSIZE, &limit) != 0 ||
        limit.rlim_cur != sizeof(block) || limit.rlim_max != sizeof(block))
        return 908;
    if (signal(SIGXFSZ, SIG_IGN) == SIG_ERR)
        return 909;
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd == -1)
        return 910;
    ssize_t first_write = write(fd, block, sizeof(block));
    ssize_t second_write = write(fd, block, 1);
    int error = errno;
    int growth = ftruncate(fd, sizeof(block) + 1);
    int growth_error = errno;
    close(fd);
    return first_write == sizeof(block) && second_write == -1 && error == EFBIG &&
           growth == -1 && growth_error == EFBIG ? 0 : 911;
}

int stata_call(int argc, char *argv[]) {
    if (argc == 1 && strcmp(argv[0], "process") == 0)
        return process_probe();
    if (argc == 2 && strcmp(argv[0], "connect") == 0)
        return connect_probe(argv[1]);
    if (argc == 2 && strcmp(argv[0], "file_limit") == 0)
        return file_limit_probe(argv[1]);
    if (argc == 2 && strcmp(argv[0], "closed_fd") == 0)
        return fcntl(atoi(argv[1]), F_GETFD) == -1 && errno == EBADF ? 0 : 916;
    if (argc == 2 && strcmp(argv[0], "read_denied") == 0)
        return read_probe(argv[1], -1);
    if (argc == 3 && strcmp(argv[0], "read") == 0)
        return read_probe(argv[1], atoi(argv[2]));
    if (argc == 3 && strcmp(argv[0], "link") == 0)
        return link(argv[1], argv[2]) == -1 && denied(errno) ? 0 : 914;
    if (argc == 2 && strcmp(argv[0], "race") == 0) {
        for (int i = 0; i < 20000; ++i) {
            int result = read_probe(argv[1], 'A');
            if (result == 902)
                return 915; // Successfully opened a file with the wrong contents.
        }
        return 0;
    }
    return 919;
}
