#!/usr/bin/env -S node --disable-warning=ExperimentalWarning
// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The fake gh (answers.ts): it answers only from the table the scenario wrote.
import { runFake } from "./answers.ts";

await runFake("gh");
