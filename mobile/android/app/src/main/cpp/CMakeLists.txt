cmake_minimum_required(VERSION 3.18.1)

project(uapp LANGUAGES C)

set(CMAKE_C_STANDARD 99)
set(CMAKE_C_STANDARD_REQUIRED ON)

add_library(uapp SHARED
    u_program.c
    mobile_entry.c
)

find_library(log-lib log)

target_link_libraries(uapp PRIVATE ${log-lib})
