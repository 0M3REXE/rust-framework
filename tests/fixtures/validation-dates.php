<?php

// Calendar dates and scoped comparisons, with explicit Omega policy differences.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
date_default_timezone_set('UTC');
$translations = require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', $translations);
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$fixtures = [];
$labels = ['event_date' => 'Event date', 'starts_on' => 'Start date'];
$record = function ($rule, $input, $nullable, $omegaErrors = null) use ($factory, $labels, $translations, &$fixtures) {
    $rules = ['bail', 'date'];
    if ($rule !== 'date') { $rules[] = $rule.':starts_on'; }
    if ($nullable) { $rules[] = 'nullable'; }
    $errors = (object) $factory->make($input, ['event_date' => $rules], [], $labels)->errors()->messages();
    // Compact numeric dates can pass Classic; Omega requires calendar text.
    if (is_int($input['event_date'] ?? null)) {
        $omegaErrors = ['event_date' => [str_replace(':attribute', 'Event date', $translations['date'])]];
    }
    $fixture = ['rule' => $rule, 'nullable' => $nullable, 'input' => (object) $input, 'errors' => $errors];
    if ($omegaErrors !== null && (object) $omegaErrors != $errors) {
        $fixture['omega_errors'] = (object) $omegaErrors;
    }
    $fixtures[] = $fixture;
};
$values = [null, '', " \t\n", false, true, 0, 20240229, [], ['2024-02-29'], ['date' => '2024-02-29'],
    'text', '0000-01-01', '0001-01-01', '9999-12-31', '1900-02-28', '1900-02-29', '2000-02-29',
    '2100-02-29', '2400-02-29', '2024-02-28', '2024-02-29', '2024-03-01', '2023-02-29',
    '2024-04-30', '2024-04-31', '2024-00-01', '2024-13-01', '2024-01-00', '2024-01-32', '２０２４-０２-２９'];
foreach ([false, true] as $nullable) {
    foreach ([[], ...array_map(fn ($value) => ['event_date' => $value], $values)] as $input) {
        $record('date', $input, $nullable);
    }
    foreach (['2024-2-9', '02/29/2024', '29 February 2024', '2024-02-29T23:30:00+02:00',
        '2024-02-29 12:00:00', ' 2024-02-29 ', "2024-02-29\n", '10000-01-01', '-0001-01-01',
        '+002024-02-29', '2024-W09-4', '2024-060', 'tomorrow', "2024-02-29\0"] as $value) {
        $message = str_replace(':attribute', 'Event date', $translations['date']);
        $record('date', ['event_date' => $value], $nullable, ['event_date' => [$message]]);
    }
}
foreach (['after', 'after_or_equal', 'before', 'before_or_equal'] as $rule) {
    foreach ([false, true] as $nullable) {
        foreach ([[], ...array_map(fn ($value) => ['event_date' => $value], $values)] as $left) {
            foreach (['0001-01-01', '9999-12-31', '2000-02-29', '2024-02-28', '2024-02-29', '2024-03-01'] as $reference) {
                $record($rule, $left + ['starts_on' => $reference], $nullable);
            }
        }
        foreach ([[], ...array_map(fn ($value) => ['starts_on' => $value],
            [null, '', false, true, 0, 'text', '0000-01-01', '2023-02-29', '2024-02-30',
                '2024-2-9', '02/29/2024', '2024-02-29T00:00:00Z', 'tomorrow'])] as $reference) {
            $message = str_replace([':attribute', ':date'], ['Event date', 'Start date'], $translations[$rule]);
            $record($rule, ['event_date' => '2024-02-29'] + $reference, $nullable, ['event_date' => [$message]]);
        }
    }
}
file_put_contents(__DIR__.'/validation-dates.json', "[\n".implode(",\n", array_map(fn ($fixture) => json_encode($fixture, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES | JSON_PRESERVE_ZERO_FRACTION), $fixtures))."\n]\n");
