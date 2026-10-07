<?php

// RFC 3339 input policy and Classic before/after messages and instant comparisons.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
date_default_timezone_set('UTC');
$translations = require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', $translations);
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$fixtures = [];
$labels = ['event_time' => 'Event time', 'starts_at' => 'Start time'];
$message = fn ($rule) => str_replace([':attribute', ':date'], ['Event time', 'Start time'], $translations[$rule]);
$record = function ($rule, $input, $nullable, $omegaErrors) use ($factory, $labels, &$fixtures) {
    $rules = ['bail', 'date'];
    if ($rule !== 'datetime') { $rules[] = $rule.':starts_at'; }
    if ($nullable) { $rules[] = 'nullable'; }
    $errors = (object) $factory->make($input, ['event_time' => $rules], [], $labels)->errors()->messages();
    $fixture = ['rule' => $rule, 'nullable' => $nullable, 'input' => (object) $input, 'errors' => $errors];
    if ((object) $omegaErrors != $errors) { $fixture['omega_errors'] = (object) $omegaErrors; }
    $fixtures[] = $fixture;
};

// The validity flag describes Omega's explicit input contract, independently of PHP parsing.
$shapes = [
    [false, false], [true, false], [0, false], [20240229, false], [[], false], [['x'], false],
    ['2024-02-29T00:00:00Z', true], ['2024-02-29t00:00:00z', true],
    ['2024-02-29T00:00:00+00:00', true], ['2024-02-29T00:00:00-00:00', true],
    ['2024-02-29T12:00:00+05:30', true], ['2024-02-29T12:00:00-03:30', true],
    ['2024-02-29T00:00:00.1Z', true], ['2024-02-29T00:00:00.123456789Z', true],
    ['2024-02-29T00:00:00.000000001+23:59', true],
    ['0000-02-29T00:00:00Z', true], ['0001-01-01T00:00:00Z', true],
    ['9999-12-30T22:00:00.999999999Z', true], ['2000-02-29T00:00:00Z', true],
    ['9999-12-31T21:59:00.999999999+23:59', true],
    ['9999-12-30T22:00:01Z', false], ['9999-12-31T23:59:59Z', false],
    ['1900-02-29T00:00:00Z', false], ['2023-02-29T00:00:00Z', false],
    ['2024-04-31T00:00:00Z', false], ['2024-13-01T00:00:00Z', false],
    ['2024-01-00T00:00:00Z', false], ['2024-02-29', false],
    ['2024-02-29T00:00:00', false], ['2024-02-29T00:00Z', false],
    ['2024-02-29 00:00:00Z', false], ['2024-02-29T24:00:00Z', false],
    ['2024-02-29T00:60:00Z', false], ['2024-02-29T00:00:60Z', false],
    ['2016-12-31T23:59:60Z', false], ['2024-02-29T00:00:00.Z', false],
    ['2024-02-29T00:00:00.1234567890Z', false], ['2024-02-29T00:00:00,1Z', false],
    ['2024-02-29T00:00:00+24:00', false], ['2024-02-29T00:00:00+00:60', false],
    ['2024-02-29T00:00:00+05', false], ['2024-02-29T00:00:00+0530', false],
    ['2024-02-29T00:00:00+05:30:01', false], ['2024-02-29T00:00:00Z[UTC]', false],
    ['2024-02-29T00:00:00Zextra', false], ['2024-2-29T00:00:00Z', false],
    ['+002024-02-29T00:00:00Z', false], ['-0001-02-29T00:00:00Z', false],
    ['２０２４-02-29T00:00:00Z', false], ['tomorrow', false],
    ["2024-02-29T00:00:00Z\0", false], [' 2024-02-29T00:00:00Z ', false],
];
foreach ([false, true] as $nullable) {
    foreach ([[], ['event_time' => ''], ['event_time' => " \t\n"], ['event_time' => null]] as $input) {
        $expected = isset($input['event_time']) || $nullable || !array_key_exists('event_time', $input)
            ? [] : ['event_time' => [$message('date')]];
        $record('datetime', $input, $nullable, $expected);
    }
    foreach ($shapes as [$value, $valid]) {
        $record('datetime', ['event_time' => $value], $nullable,
            $valid ? [] : ['event_time' => [$message('date')]]);
    }
}

// Ordered instants, including different offsets representing the same instant.
$instants = [
    ['1969-12-31T23:59:59Z', 0], ['1970-01-01T00:00:00Z', 1],
    ['2024-02-28T23:00:00Z', 2], ['2024-02-29T00:00:00+01:00', 2],
    ['2024-02-29T00:00:00Z', 3], ['2024-02-28T19:00:00-05:00', 3],
    ['2024-02-29T05:30:00+05:30', 3], ['2024-02-29T00:00:01Z', 4],
    ['2025-01-01T00:00:00Z', 5],
];
$pairs = [];
foreach ($instants as [$left, $leftOrder]) {
    foreach ($instants as [$right, $rightOrder]) {
        $pairs[] = [$left, $right, $leftOrder <=> $rightOrder];
    }
}
// Classic's getTimestamp compares whole seconds. Omega compares nanoseconds.
$pairs = [...$pairs,
    ['2024-02-29T00:00:00.000000001Z', '2024-02-29T00:00:00Z', 1],
    ['2024-02-29T00:00:00Z', '2024-02-29T00:00:00.000000001Z', -1],
    ['2024-02-29T00:00:00.123456789Z', '2024-02-28T19:00:00.123456789-05:00', 0],
    ['1969-12-31T23:59:59.999999999Z', '1970-01-01T00:00:00Z', -1],
    ['2024-12-31T23:59:59.999999999Z', '2025-01-01T00:00:00Z', -1],
    ['2024-02-29T00:00:00.1Z', '2024-02-29T00:00:00.10Z', 0],
];
foreach (['after', 'after_or_equal', 'before', 'before_or_equal'] as $rule) {
    foreach ($pairs as [$left, $right, $order]) {
        $valid = match ($rule) {
            'after' => $order > 0, 'after_or_equal' => $order >= 0,
            'before' => $order < 0, 'before_or_equal' => $order <= 0,
        };
        $record($rule, ['event_time' => $left, 'starts_at' => $right], false,
            $valid ? [] : ['event_time' => [$message($rule)]]);
    }
    foreach ([[], ['starts_at' => null], ['starts_at' => ''], ['starts_at' => false],
        ['starts_at' => 'text'], ['starts_at' => '2024-02-29'],
        ['starts_at' => '2024-02-29T00:00:00'], ['starts_at' => '2024-02-30T00:00:00Z']] as $reference) {
        $record($rule, ['event_time' => '2024-02-29T00:00:00Z'] + $reference, false,
            ['event_time' => [$message($rule)]]);
    }
}
file_put_contents(__DIR__.'/validation-datetime.json', "[\n".implode(",\n", array_map(fn ($fixture) => json_encode($fixture, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES | JSON_PRESERVE_ZERO_FRACTION), $fixtures))."\n]\n");
