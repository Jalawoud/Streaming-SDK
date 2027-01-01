// A native entry point lets Linux file managers recognize an executable even
// when the attached Python zip application contains binary data.
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

int main(int argc, char **argv) {
    char path[PATH_MAX + 1];
    ssize_t length = readlink("/proc/self/exe", path, PATH_MAX);
    if (length < 1 || length == PATH_MAX) {
        fputs("Could not locate the setup executable.\n", stderr);
        return 1;
    }
    path[length] = '\0';
    char **args = calloc((size_t)argc + 3, sizeof(*args));
    if (!args)
        return 1;
    args[0] = "/usr/bin/python3";
    args[1] = "-I";
    args[2] = path;
    for (int i = 1; i < argc; ++i)
        args[i + 2] = argv[i];
    execv(args[0], args);
    perror("Setup requires /usr/bin/python3");
    execl("/usr/bin/kdialog", "kdialog", "--error",
          "Setup requires Python 3. Install the python package and try again.", (char *)NULL);
    return 1;
}
