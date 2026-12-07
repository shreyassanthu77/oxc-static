const std = @import("std");

pub const repo = "https://github.com/shreyassanthu77/oxc-static";

pub const artifacts = &[_][]const u8{
    "oxc_parser",
    "oxc_semantic",
};

pub const platforms = &[_][]const u8{
    "x86_64-linux",
    "aarch64-linux",
    "riscv64-linux",
    "arm-linux",
    "x86-linux",
    "x86_64-macos",
    "aarch64-macos",
    "x86_64-windows",
    "aarch64-windows",
};

pub const dependency_names = zipLists([2]List{
    .{ artifacts, .snake },
    .{ platforms, .snake },
}, "_", "", "");

pub const release_artifact_names = zipLists([2]List{
    .{ artifacts, .snake },
    .{ platforms, .unchanged },
}, "-", "", ".tar.gz");

const List = struct { []const []const u8, Case };
fn zipLists(
    comptime lists: [2]List,
    comptime delimiter: []const u8,
    comptime leading: []const u8,
    comptime trailing: []const u8,
) [lists[0].@"0".len * lists[1].@"0".len][]const u8 {
    const list0 = changeCase(lists[0].@"0", lists[0].@"1");
    const list1 = changeCase(lists[1].@"0", lists[1].@"1");

    var res: [list0.len * list1.len][]const u8 = undefined;
    for (list0, 0..) |str0, i| {
        for (list1, 0..) |str1, j| {
            const str = leading ++ str0 ++ delimiter ++ str1 ++ trailing;
            res[i * list1.len + j] = str;
        }
    }

    const final = res[0..res.len].*;
    return final;
}

const Case = enum {
    snake,
    kebab,
    unchanged,
};

fn changeCase(comptime list: []const []const u8, comptime case: Case) [list.len][]const u8 {
    if (case == .unchanged) return list[0..].*;

    const target_ch = switch (case) {
        .snake => '-',
        .kebab => '_',
        else => unreachable,
    };
    const replacement_ch = switch (case) {
        .snake => '_',
        .kebab => '-',
        else => unreachable,
    };

    var res: [list.len][]const u8 = undefined;
    for (list, 0..) |str, i| {
        var a: [str.len]u8 = undefined;
        for (str, 0..) |c, j| {
            if (c == target_ch) {
                a[j] = replacement_ch;
            } else {
                a[j] = c;
            }
        }
        const final = a[0..].*;
        res[i] = final[0..];
    }
    const final = res[0..res.len].*;
    return final;
}
